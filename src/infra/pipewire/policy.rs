// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use super::graph::{Graph, Node, NodeKind, Port};
use super::stream::StreamConfig;
use crate::domain::routing::{CaptureConfig, CaptureMode};
use crate::dsp::{ChannelLayout, ChannelPosition, MAX_AUDIO_CHANNELS};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct LinkSpec {
    pub output_node: u32,
    pub output_port: u32,
    pub input_node: u32,
    pub input_port: u32,
}

pub(super) struct Plan {
    pub stream: StreamConfig,
    pub sources: Vec<u32>,
    pub truncated: usize,
}

pub(super) fn plan(graph: &Graph, config: &CaptureConfig, tap_id: Option<u32>) -> Plan {
    let mut plan = Plan {
        stream: StreamConfig {
            layout: initial_layout(config.mode),
            target: None,
            passive: true,
        },
        sources: Vec::new(),
        truncated: 0,
    };
    match config.mode {
        CaptureMode::Applications => {
            for node in graph.nodes() {
                if let Some(identity) = node.playback_identity()
                    && config.stream_enabled(identity)
                    && graph.external_routes(node.id, tap_id).next().is_some()
                {
                    plan.sources.push(node.id);
                    plan.truncated += graph
                        .output_ports(node)
                        .len()
                        .saturating_sub(MAX_AUDIO_CHANNELS);
                }
            }
        }
        CaptureMode::Device => {
            let Some(device) = config
                .device
                .as_deref()
                .map_or_else(|| graph.default_sink(), |token| graph.find_device(token))
            else {
                return plan;
            };
            let ports = graph.output_ports(device);
            plan.truncated = ports.len().saturating_sub(MAX_AUDIO_CHANNELS);
            plan.stream.layout = port_layout(&ports).unwrap_or(plan.stream.layout);
            plan.stream.target = device
                .serial
                .filter(|_| matches!(device.kind, NodeKind::Sink | NodeKind::Source));
            if plan.stream.target.is_some() {
                plan.stream.passive = device.kind == NodeKind::Sink;
            } else {
                plan.sources.push(device.id);
                plan.stream.passive = ports.iter().all(|port| port.monitor);
            }
        }
    }
    plan
}

pub(super) fn initial_layout(mode: CaptureMode) -> ChannelLayout {
    match mode {
        CaptureMode::Applications => ChannelLayout::SURROUND,
        CaptureMode::Device => ChannelLayout::STEREO,
    }
}

fn port_layout(ports: &[&Port]) -> Option<ChannelLayout> {
    let positions = std::array::from_fn(|index| {
        ports
            .get(index)
            .map_or(ChannelPosition::Unknown, |port| port.channel)
    });
    ChannelLayout::new(ports.len().min(MAX_AUDIO_CHANNELS), positions)
}

fn tap_inputs(ports: &[&Port], layout: &[ChannelPosition]) -> Option<Vec<u32>> {
    let mut targets = vec![None; layout.len()];
    for port in ports {
        if let Some(index) = layout.iter().position(|&channel| channel == port.channel) {
            targets[index].get_or_insert(port.global_id);
        }
    }
    for ordinal in 0..targets.len() {
        if targets[ordinal].is_none() {
            let preferred = ports.get(ordinal);
            targets[ordinal] = preferred
                .into_iter()
                .chain(ports)
                .map(|port| port.global_id)
                .find(|&id| !targets.contains(&Some(id)));
        }
    }
    targets.into_iter().collect()
}

fn speaker_roles(layout: ChannelLayout) -> [ChannelPosition; MAX_AUDIO_CHANNELS] {
    use ChannelPosition::*;
    let mut positions = [Unknown; MAX_AUDIO_CHANNELS];
    let mut aux_count = 0;
    for (position, &channel) in positions.iter_mut().zip(layout.positions()) {
        *position = channel;
        if let Aux(index) = channel {
            aux_count = aux_count.max(usize::from(index) + 1);
        }
    }
    let aux = ChannelPosition::fallback(aux_count);
    for position in &mut positions {
        if let Aux(index) = *position {
            *position = match aux.get(usize::from(index)) {
                Some(Mono) => FrontLeft,
                Some(&role) => role,
                None => Unknown,
            };
        }
    }
    ChannelPosition::resolve_surrounds(&mut positions);
    positions
}

pub(super) fn desired_links(graph: &Graph, plan: &Plan, tap: &Node) -> BTreeSet<LinkSpec> {
    use ChannelPosition::*;
    if plan.sources.is_empty() {
        return BTreeSet::new();
    }
    let tap_layout = plan.stream.layout.positions();
    let Some(targets) = tap_inputs(&graph.input_ports(tap), tap_layout) else {
        return BTreeSet::new();
    };

    let mut links = BTreeSet::new();
    for source in plan.sources.iter().filter_map(|id| graph.node(*id)) {
        let ports = graph.output_ports(source);
        let Some(layout) = port_layout(&ports) else {
            continue;
        };
        let link = |output: &Port, input_port| LinkSpec {
            output_node: source.id,
            output_port: output.global_id,
            input_node: tap.id,
            input_port,
        };
        // Preserve exact port identities before inferring AUX speaker roles.
        if layout == plan.stream.layout {
            for (output, &input) in ports.into_iter().zip(&targets) {
                links.insert(link(output, input));
            }
            continue;
        }
        for (output, channel) in ports.into_iter().zip(speaker_roles(layout)) {
            // The tap's 7.1 layout lacks these, so fold them into its nearest speakers.
            let remixed: &[_] = match channel {
                Mono => &[FrontLeft, FrontRight],
                RearCenter => &[RearLeft, RearRight],
                FrontLeftCenter => &[FrontLeft],
                FrontRightCenter => &[FrontRight],
                _ => std::slice::from_ref(&channel),
            };
            for role in remixed {
                if let Some(index) = tap_layout.iter().position(|p| p == role) {
                    links.insert(link(output, targets[index]));
                }
            }
        }
    }
    links
}

#[cfg(test)]
mod tests {
    use super::super::graph::GraphLink;
    use super::*;
    use crate::domain::routing::StreamIdentity;
    use crate::dsp::ChannelPosition::{
        Aux, FrontCenter as FC, FrontLeft as FL, FrontLeftCenter as FLC, FrontRight as FR,
        FrontRightCenter as FRC, LowFrequency as LFE, RearLeft as RL, RearRight as RR,
        SideLeft as SL, SideRight as SR, Unknown,
    };
    use pipewire::spa::utils::Direction;

    const TAP: u32 = 100;
    const LAYOUTS: &[(&[ChannelPosition], &[u32])] = &[
        (&[FL, FR, RL, RR], &[0, 1, 6, 7]),
        (&[FL, FR, FC, RL, RR], &[0, 1, 2, 6, 7]),
        (&[FL, FR, FC, LFE, RL, RR], &[0, 1, 2, 3, 6, 7]),
        (&[FL, FR, FC, LFE, SL, SR], &[0, 1, 2, 3, 6, 7]),
        (
            &[FL, FR, FC, LFE, RL, RR, SL, SR],
            &[0, 1, 2, 3, 4, 5, 6, 7],
        ),
        (
            &[FL, FR, FC, LFE, RL, RR, Aux(6), Aux(7)],
            &[0, 1, 2, 3, 4, 5, 6, 7],
        ),
        (
            &[FL, FR, FC, LFE, Aux(4), Aux(5), SL, SR],
            &[0, 1, 2, 3, 4, 5, 6, 7],
        ),
        (
            &[Aux(0), Aux(1), Aux(2), Aux(3), Aux(4), Aux(5)],
            &[0, 1, 2, 3, 6, 7],
        ),
        (
            &[
                Aux(0),
                Aux(1),
                Aux(2),
                Aux(3),
                Aux(4),
                Aux(5),
                Aux(6),
                Aux(7),
            ],
            &[0, 1, 2, 3, 4, 5, 6, 7],
        ),
        (
            &[FL, FR, FC, LFE, SL, SR, FLC, FRC],
            &[0, 1, 2, 3, 6, 7, 0, 1],
        ),
        (&[Unknown; 6], &[0, 1, 2, 3, 6, 7]),
        (&[Unknown; 8], &[0, 1, 2, 3, 4, 5, 6, 7]),
        (
            &[SR, RL, FC, FL, SL, RR, FR, LFE],
            &[7, 4, 2, 0, 6, 5, 1, 3],
        ),
    ];

    fn add_node(graph: &mut Graph, id: u32, direction: Direction, positions: &[ChannelPosition]) {
        graph.upsert_node(Node {
            id,
            kind: if direction == Direction::Output {
                NodeKind::Playback
            } else {
                NodeKind::Other
            },
            identity: Some(StreamIdentity(format!("test:{id}").into())),
            ..Default::default()
        });
        for (index, &channel) in positions.iter().enumerate().rev() {
            graph.upsert_port(Port {
                global_id: id * 100 + index as u32,
                local_id: index as u32,
                node_id: id,
                channel,
                direction: Some(direction),
                ..Default::default()
            });
        }
        if direction == Direction::Output {
            graph.upsert_link(
                id + 9_000,
                GraphLink {
                    output_node: id,
                    input_node: 99,
                    active: true,
                },
            );
        }
    }

    fn expected_links(source: u32, inputs: impl Iterator<Item = u32>) -> BTreeSet<LinkSpec> {
        inputs
            .enumerate()
            .map(|(output, input)| LinkSpec {
                output_node: source,
                output_port: source * 100 + output as u32,
                input_node: TAP,
                input_port: TAP * 100 + input,
            })
            .collect()
    }

    #[test]
    fn tap_fallback_preserves_known_channels() {
        let mut graph = Graph::default();
        add_node(&mut graph, TAP, Direction::Input, &[FR, Unknown]);
        let ports = graph.input_ports(graph.node(TAP).unwrap());
        assert_eq!(tap_inputs(&ports, &[FL, FR]), Some(vec![10001, 10000]));
        assert_eq!(tap_inputs(&ports, &[FL, FR, FC]), None);
    }

    #[test]
    fn application_links_preserve_surround_roles_on_the_shared_bus() {
        let mut graph = Graph::default();
        let mut tap_layout = ChannelPosition::SURROUND;
        tap_layout.reverse();
        add_node(&mut graph, TAP, Direction::Input, &tap_layout);
        let mut expected = BTreeSet::new();
        for (index, &(layout, destinations)) in LAYOUTS.iter().enumerate() {
            let id = index as u32 + 1;
            add_node(&mut graph, id, Direction::Output, layout);
            expected.extend(expected_links(id, destinations.iter().map(|port| 7 - port)));
        }
        let plan = plan(&graph, &CaptureConfig::default(), Some(TAP));
        assert_eq!(plan.stream.layout, ChannelLayout::SURROUND);
        assert_eq!(
            desired_links(&graph, &plan, graph.node(TAP).unwrap()),
            expected
        );
    }

    #[test]
    fn device_links_keep_negotiated_port_names_and_order() {
        for &(layout, _) in LAYOUTS
            .iter()
            .filter(|(layout, _)| !layout.contains(&Unknown))
        {
            let mut graph = Graph::default();
            add_node(&mut graph, 1, Direction::Output, layout);
            graph.upsert_node(Node {
                id: 1,
                device: true,
                ..Default::default()
            });
            let mut tap_layout = layout.to_vec();
            tap_layout.reverse();
            add_node(&mut graph, TAP, Direction::Input, &tap_layout);
            let plan = plan(
                &graph,
                &CaptureConfig {
                    mode: CaptureMode::Device,
                    device: Some("node#1".into()),
                    ..Default::default()
                },
                Some(TAP),
            );
            assert_eq!(plan.stream.layout.positions(), layout);
            assert_eq!(plan.sources, [1]);
            assert_eq!(
                desired_links(&graph, &plan, graph.node(TAP).unwrap()),
                expected_links(1, (0..layout.len() as u32).rev()),
            );
        }
    }
}

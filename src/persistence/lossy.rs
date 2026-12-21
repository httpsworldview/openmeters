// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Maika Namuo

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use tracing::warn;

fn object(value: Value, scope: &str) -> Option<Map<String, Value>> {
    let Value::Object(map) = value else {
        warn!("[settings] {scope} must be an object");
        return None;
    };
    Some(map)
}

pub(super) fn value<T: DeserializeOwned>(value: Value, scope: &str) -> Option<T> {
    T::deserialize(value)
        .inspect_err(|err| warn!("[settings] invalid {scope}: {err}"))
        .ok()
}

pub(super) struct Fields<'a> {
    map: Map<String, Value>,
    scope: &'a str,
}

pub(super) trait ReadFields {
    fn read_fields(&mut self, fields: &mut Fields<'_>);
}

// The object at `value` read over `out`, or None when it is not an object.
pub(super) fn read<T: ReadFields>(value: Value, scope: &str, mut out: T) -> Option<T> {
    let mut input = Fields {
        map: object(value, scope)?,
        scope,
    };
    out.read_fields(&mut input);
    for key in input.map.keys() {
        warn!("[settings] unsupported {scope}.{key}");
    }
    Some(out)
}

pub(super) fn settings<T: ReadFields + Default>(value: Value, scope: &str) -> T {
    read(value, scope, T::default()).unwrap_or_default()
}

impl Fields<'_> {
    pub(super) fn parse<T>(
        &mut self,
        key: &str,
        out: &mut T,
        parse: impl FnOnce(Value, &str) -> Option<T>,
    ) {
        if let Some(raw) = self.map.remove(key)
            && let Some(parsed) = parse(raw, &format!("{}.{key}", self.scope))
        {
            *out = parsed;
        }
    }

    pub(super) fn field<T: DeserializeOwned>(&mut self, key: &str, out: &mut T) {
        self.parse(key, out, value);
    }

    pub(super) fn nested<T: ReadFields + Default>(&mut self, key: &str, out: &mut T) {
        self.parse(key, out, |raw, scope| Some(settings(raw, scope)));
    }

    pub(super) fn keyed<K: DeserializeOwned + Ord + Copy, T>(
        &mut self,
        key: &str,
        out: &mut BTreeMap<K, T>,
        mut parse: impl FnMut(K, Value, &str) -> Option<T>,
    ) {
        self.parse(key, out, |raw, scope| {
            let entries = object(raw, scope)?.into_iter().filter_map(|(key, raw)| {
                let scope = format!("{scope}.{key}");
                let key = value(Value::String(key), &scope)?;
                Some((key, parse(key, raw, &scope)?))
            });
            Some(entries.collect())
        });
    }

    pub(super) fn list<T: DeserializeOwned>(&mut self, key: &str, out: &mut Vec<T>) {
        self.parse(key, out, |raw, scope| {
            let Value::Array(items) = raw else {
                warn!("[settings] {scope} must be an array");
                return None;
            };
            let item = format!("{scope} item");
            Some(
                items
                    .into_iter()
                    .filter_map(|raw| value(raw, &item))
                    .collect(),
            )
        });
    }
}

// A struct with per-field defaults, and a reader over exactly those fields.
macro_rules! settings_struct {
    (
        $(#[$attr:meta])*
        $vis:vis struct $name:ident {
            $($(#[$field_attr:meta])* $field_vis:vis $field:ident: $ty:ty $(= $default:expr)?),* $(,)?
        }
    ) => {
        $crate::macros::default_struct! {
            $(#[$attr])*
            $vis struct $name {
                $($(#[$field_attr])* $field_vis $field: $ty $(= $default)?,)*
            }
        }

        impl $crate::persistence::lossy::ReadFields for $name {
            fn read_fields(&mut self, fields: &mut $crate::persistence::lossy::Fields<'_>) {
                $(fields.field(stringify!($field), &mut self.$field);)*
            }
        }
    };
}
pub(super) use settings_struct;

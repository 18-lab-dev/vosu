//! Direct zero-Serde O(|filter|) filtered projection from typed DTOs straight
//! into JSON bytes, preserving exact JavaScript property lookup, key ordering,
//! null omission, nonfinite float handling, and UTF-16 string indexing.

use std::{borrow::Cow, io, sync::Arc};

use bytes::Bytes;
use vosu_osu_model::{
    memory::{RankedPlay, RankedPlayUserInfo},
    states::{CalculateMods, Mod},
};
use vosu_surface::filter::Filter;

use super::value::{in_filter_order, javascript_array_index, write_integer, write_json_str};

#[derive(Clone, Copy)]
pub enum ProjectMode<'f> {
    Whole,
    Nested(&'f [Filter]),
}

/// A typed value that can be projected directly through legacy [`Filter`] lists
/// without Serde dispatch or intermediate `ProjectionValue` trees.
pub trait Project {
    /// Whether this value is JavaScript `null` (omitted under `Filter::Nested`).
    /// Non-finite floats return `false` (matching `ProjectionValue::NonFiniteNumber`).
    #[inline]
    fn is_js_null(&self) -> bool {
        false
    }

    /// Writes the full JSON representation of `self` in JS property order.
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()>;

    /// Writes a slice of `Self` as a JSON array; overridden by `f64` to use the
    /// batched stack-staged number array writer.
    #[inline]
    fn write_slice_whole(slice: &[Self], out: &mut Vec<u8>) -> io::Result<()>
    where
        Self: Sized,
    {
        out.push(b'[');
        for (index, item) in slice.iter().enumerate() {
            if index != 0 {
                out.push(b',');
            }
            item.write_whole(out)?;
        }
        out.push(b']');
        Ok(())
    }

    /// Returns `true` if `key` resolves on `self` (and for `nested`, is not JS `null`).
    #[inline]
    fn has_projected(&self, _key: &str, _nested: bool) -> bool {
        false
    }

    /// If `key` resolves on `self` (and for `Nested`, is not JS `null`), emits
    /// separator, JSON-quoted `key`, `:`, and the projected value.
    #[inline]
    fn write_projected(
        &self,
        _out: &mut Vec<u8>,
        _key: &str,
        _mode: ProjectMode<'_>,
        _written: &mut bool,
    ) -> io::Result<()> {
        Ok(())
    }
}

/// Writes one resolved member (`key`: `value`) inside `write_whole`.
#[inline]
pub fn write_member_value<T: Project + ?Sized>(
    out: &mut Vec<u8>,
    key: &str,
    value: &T,
    written: &mut bool,
) -> io::Result<()> {
    if *written {
        out.push(b',');
    }
    *written = true;
    write_json_str(out, key);
    out.push(b':');
    value.write_whole(out)
}

/// Projects `document` through `filters` directly into `Bytes`.
#[inline]
pub fn project_to_bytes<T: Project + ?Sized>(
    document: &T,
    filters: &[Filter],
) -> Result<Bytes, serde_json::Error> {
    let mut out = Vec::with_capacity(128);
    write_project_filters(&mut out, document, filters)
        .map_err(<serde_json::Error as serde::ser::Error>::custom)?;
    Ok(Bytes::from(out))
}

/// Writes `value` projected through `filters` as a JSON object into `out`.
#[inline]
pub fn write_project_filters<T: Project + ?Sized>(
    out: &mut Vec<u8>,
    value: &T,
    filters: &[Filter],
) -> io::Result<()> {
    if in_filter_order(filters) {
        out.push(b'{');
        let mut written = false;
        for filter in filters {
            match filter {
                Filter::Field(field) => {
                    value.write_projected(out, field, ProjectMode::Whole, &mut written)?;
                }
                Filter::Nested { field, keys } => {
                    value.write_projected(out, field, ProjectMode::Nested(keys), &mut written)?;
                }
            }
        }
        out.push(b'}');
        return Ok(());
    }
    write_project_filters_general(out, value, filters)
}

#[cold]
#[inline(never)]
fn write_project_filters_general<T: Project + ?Sized>(
    out: &mut Vec<u8>,
    value: &T,
    filters: &[Filter],
) -> io::Result<()> {
    let mut entries: Vec<(&str, ProjectMode<'_>)> = Vec::with_capacity(filters.len());
    for filter in filters {
        let (field, mode, nested) = match filter {
            Filter::Field(field) => (field.as_str(), ProjectMode::Whole, false),
            Filter::Nested { field, keys } => {
                (field.as_str(), ProjectMode::Nested(keys.as_slice()), true)
            }
        };
        if !value.has_projected(field, nested) {
            continue;
        }
        match entries.iter_mut().find(|(key, _)| *key == field) {
            Some((_, existing)) => *existing = mode,
            None => entries.push((field, mode)),
        }
    }
    const SCANNED_INDICES: usize = 8;
    let index_count = entries
        .iter()
        .filter(|(key, _)| javascript_array_index(key).is_some())
        .count();
    out.push(b'{');
    let mut written = false;
    if index_count <= SCANNED_INDICES {
        let mut previous = None;
        for _ in 0..index_count {
            let (order, &(field, mode)) = entries
                .iter()
                .enumerate()
                .filter_map(|(pos, entry)| {
                    javascript_array_index(entry.0).map(|idx| ((idx, pos), entry))
                })
                .filter(|(order, _)| previous.is_none_or(|prev| *order > prev))
                .min_by_key(|(order, _)| *order)
                .expect("a counted index key remains");
            previous = Some(order);
            value.write_projected(out, field, mode, &mut written)?;
        }
    } else {
        let mut indices: Vec<_> = entries
            .iter()
            .filter_map(|&(field, mode)| {
                javascript_array_index(field).map(|idx| (idx, field, mode))
            })
            .collect();
        indices.sort_by_key(|&(idx, _, _)| idx);
        for (_, field, mode) in indices {
            value.write_projected(out, field, mode, &mut written)?;
        }
    }
    for &(field, mode) in &entries {
        if index_count == 0 || javascript_array_index(field).is_none() {
            value.write_projected(out, field, mode, &mut written)?;
        }
    }
    out.push(b'}');
    Ok(())
}

/// Emits one resolved property (`key`: `value`) under `mode`, handling comma
/// separation and `Nested` null omission.
#[inline]
pub fn write_projected_value<T: Project + ?Sized>(
    out: &mut Vec<u8>,
    key: &str,
    value: &T,
    mode: ProjectMode<'_>,
    written: &mut bool,
) -> io::Result<()> {
    match mode {
        ProjectMode::Whole => {
            if *written {
                out.push(b',');
            }
            *written = true;
            write_json_str(out, key);
            out.push(b':');
            value.write_whole(out)
        }
        ProjectMode::Nested(keys) => {
            if value.is_js_null() {
                return Ok(());
            }
            if *written {
                out.push(b',');
            }
            *written = true;
            write_json_str(out, key);
            out.push(b':');
            write_project_filters(out, value, keys)
        }
    }
}

/// Writes an arbitrary string-keyed map in JavaScript property order
/// (canonical array-index keys ascending, then remaining keys in insertion order).
pub fn write_js_entries<'a, K, V, I>(out: &mut Vec<u8>, entries: I) -> io::Result<()>
where
    K: AsRef<str> + 'a,
    V: Project + 'a,
    I: IntoIterator<Item = (&'a K, &'a V)> + Clone,
{
    const SCANNED_INDICES: usize = 8;
    let index_count = entries
        .clone()
        .into_iter()
        .filter(|(k, _)| javascript_array_index(k.as_ref()).is_some())
        .count();
    out.push(b'{');
    let mut written = false;
    let mut emit = |out: &mut Vec<u8>, key: &str, value: &V| -> io::Result<()> {
        if written {
            out.push(b',');
        }
        written = true;
        write_json_str(out, key);
        out.push(b':');
        value.write_whole(out)
    };
    if index_count <= SCANNED_INDICES {
        let mut previous = None;
        for _ in 0..index_count {
            let (order, key, value) = entries
                .clone()
                .into_iter()
                .enumerate()
                .filter_map(|(pos, (k, v))| {
                    javascript_array_index(k.as_ref()).map(|idx| ((idx, pos), k.as_ref(), v))
                })
                .filter(|(order, _, _)| previous.is_none_or(|prev| *order > prev))
                .min_by_key(|(order, _, _)| *order)
                .expect("a counted index key remains");
            previous = Some(order);
            emit(out, key, value)?;
        }
    } else {
        let mut indices: Vec<_> = entries
            .clone()
            .into_iter()
            .filter_map(|(k, v)| javascript_array_index(k.as_ref()).map(|idx| (idx, k.as_ref(), v)))
            .collect();
        indices.sort_by_key(|&(idx, _, _)| idx);
        for (_, key, value) in indices {
            emit(out, key, value)?;
        }
    }
    for (k, v) in entries {
        if index_count == 0 || javascript_array_index(k.as_ref()).is_none() {
            emit(out, k.as_ref(), v)?;
        }
    }
    out.push(b'}');
    Ok(())
}

/// Implements [`Project`] for a struct in exact Serde wire declaration order.
/// Prefix optional `skip_serializing_if = "Option::is_none"` fields with `opt`.
#[macro_export]
macro_rules! impl_project_struct {
    (@write $key:literal, $val:expr, $out:ident, $written:ident) => {
        $crate::filtered::write_member_value($out, $key, &$val, &mut $written)?;
    };
    (@write opt $key:literal, $val:expr, $out:ident, $written:ident) => {
        if let Some(value) = &$val {
            $crate::filtered::write_member_value($out, $key, value, &mut $written)?;
        }
    };
    (@has $val:expr, $nested:ident) => {
        !$nested || !$crate::filtered::Project::is_js_null(&$val)
    };
    (@has opt $val:expr, $nested:ident) => {
        match &$val {
            Some(value) => !$nested || !$crate::filtered::Project::is_js_null(value),
            None => false,
        }
    };
    (@proj $key:ident, $val:expr, $out:ident, $mode:ident, $written:ident) => {
        $crate::filtered::write_projected_value($out, $key, &$val, $mode, $written)
    };
    (@proj opt $key:ident, $val:expr, $out:ident, $mode:ident, $written:ident) => {
        if let Some(value) = &$val {
            $crate::filtered::write_projected_value($out, $key, value, $mode, $written)
        } else {
            Ok(())
        }
    };
    (<$gen:ident : $bound:path> $ty:ty, |$this:ident| { $($($opt:ident)? $key:literal => $val:expr),* $(,)? }) => {
        impl<$gen: $bound> $crate::filtered::Project for $ty {
            fn write_whole(&self, out: &mut Vec<u8>) -> ::std::io::Result<()> {
                let $this = self;
                out.push(b'{');
                let mut written = false;
                $(
                    $crate::impl_project_struct!(@write $($opt)? $key, $val, out, written);
                )*
                out.push(b'}');
                Ok(())
            }

            #[inline]
            fn has_projected(&self, key: &str, nested: bool) -> bool {
                let $this = self;
                match key {
                    $(
                        $key => $crate::impl_project_struct!(@has $($opt)? $val, nested),
                    )*
                    _ => false,
                }
            }

            #[inline]
            fn write_projected(
                &self,
                out: &mut Vec<u8>,
                key: &str,
                mode: $crate::filtered::ProjectMode<'_>,
                written: &mut bool,
            ) -> ::std::io::Result<()> {
                let $this = self;
                match key {
                    $(
                        $key => $crate::impl_project_struct!(@proj $($opt)? key, $val, out, mode, written),
                    )*
                    _ => Ok(()),
                }
            }
        }
    };
    ($ty:ty, |$this:ident| { $($($opt:ident)? $key:literal => $val:expr),* $(,)? }) => {
        impl $crate::filtered::Project for $ty {
            fn write_whole(&self, out: &mut Vec<u8>) -> ::std::io::Result<()> {
                let $this = self;
                out.push(b'{');
                let mut written = false;
                $(
                    $crate::impl_project_struct!(@write $($opt)? $key, $val, out, written);
                )*
                out.push(b'}');
                Ok(())
            }

            #[inline]
            fn has_projected(&self, key: &str, nested: bool) -> bool {
                let $this = self;
                match key {
                    $(
                        $key => $crate::impl_project_struct!(@has $($opt)? $val, nested),
                    )*
                    _ => false,
                }
            }

            #[inline]
            fn write_projected(
                &self,
                out: &mut Vec<u8>,
                key: &str,
                mode: $crate::filtered::ProjectMode<'_>,
                written: &mut bool,
            ) -> ::std::io::Result<()> {
                let $this = self;
                match key {
                    $(
                        $key => $crate::impl_project_struct!(@proj $($opt)? key, $val, out, mode, written),
                    )*
                    _ => Ok(()),
                }
            }
        }
    };
}

impl Project for bool {
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(if *self { b"true" } else { b"false" });
        Ok(())
    }
}

impl Project for i64 {
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        if (0..10).contains(self) {
            out.push(b'0' + *self as u8);
        } else {
            let mut buf = [0_u8; 20];
            let len = vosu_osu_model::write_i64_to_slice(&mut buf, *self);
            out.extend_from_slice(&buf[..len]);
        }
        Ok(())
    }
}

impl Project for usize {
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        write_integer(out, false, *self as u64);
        Ok(())
    }
}

impl Project for f64 {
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        vosu_osu_model::push_js_json_number(out, *self);
        Ok(())
    }

    #[inline]
    fn write_slice_whole(slice: &[Self], out: &mut Vec<u8>) -> io::Result<()> {
        vosu_osu_model::push_js_json_f64_array(out, slice);
        Ok(())
    }
}

struct Utf16Unit(u16);

impl Project for Utf16Unit {
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        out.extend_from_slice(b"\"\\u");
        out.push(HEX[usize::from(self.0 >> 12)]);
        out.push(HEX[usize::from((self.0 >> 8) & 0xf)]);
        out.push(HEX[usize::from((self.0 >> 4) & 0xf)]);
        out.push(HEX[usize::from(self.0 & 0xf)]);
        out.push(b'"');
        Ok(())
    }

    fn has_projected(&self, key: &str, _nested: bool) -> bool {
        key == "length" || javascript_array_index(key) == Some(0)
    }

    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        if key == "length" {
            write_projected_value(out, key, &1_usize, mode, written)
        } else if javascript_array_index(key) == Some(0) {
            write_projected_value(out, key, self, mode, written)
        } else {
            Ok(())
        }
    }
}

impl Project for str {
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        write_json_str(out, self);
        Ok(())
    }

    fn has_projected(&self, key: &str, _nested: bool) -> bool {
        if key == "length" {
            return true;
        }
        let Some(index) = javascript_array_index(key).and_then(|i| usize::try_from(i).ok()) else {
            return false;
        };
        if self.is_ascii() {
            index < self.len()
        } else {
            self.encode_utf16().nth(index).is_some()
        }
    }

    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        if key == "length" {
            let len = if self.is_ascii() {
                self.len()
            } else {
                self.encode_utf16().count()
            };
            return write_projected_value(out, key, &len, mode, written);
        }
        let Some(index) = javascript_array_index(key).and_then(|i| usize::try_from(i).ok()) else {
            return Ok(());
        };
        if self.is_ascii() {
            if let Some(&byte) = self.as_bytes().get(index) {
                let buf = [byte];
                let ch = std::str::from_utf8(&buf).expect("ASCII byte is UTF-8");
                write_projected_value(out, key, ch, mode, written)?;
            }
            return Ok(());
        }
        if let Some(unit) = self.encode_utf16().nth(index) {
            if let Some(character) = char::from_u32(u32::from(unit)) {
                let mut buf = [0_u8; 4];
                let ch = character.encode_utf8(&mut buf);
                write_projected_value(out, key, ch, mode, written)?;
            } else {
                write_projected_value(out, key, &Utf16Unit(unit), mode, written)?;
            }
        }
        Ok(())
    }
}

impl Project for String {
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.as_str().write_whole(out)
    }
    #[inline]
    fn has_projected(&self, key: &str, nested: bool) -> bool {
        self.as_str().has_projected(key, nested)
    }
    #[inline]
    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        self.as_str().write_projected(out, key, mode, written)
    }
}

impl Project for Arc<str> {
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        (**self).write_whole(out)
    }
    #[inline]
    fn has_projected(&self, key: &str, nested: bool) -> bool {
        (**self).has_projected(key, nested)
    }
    #[inline]
    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        (**self).write_projected(out, key, mode, written)
    }
}

impl Project for Cow<'_, str> {
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.as_ref().write_whole(out)
    }
    #[inline]
    fn has_projected(&self, key: &str, nested: bool) -> bool {
        self.as_ref().has_projected(key, nested)
    }
    #[inline]
    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        self.as_ref().write_projected(out, key, mode, written)
    }
}

impl<T: Project + ?Sized> Project for &T {
    #[inline]
    fn is_js_null(&self) -> bool {
        (**self).is_js_null()
    }
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        (**self).write_whole(out)
    }
    #[inline]
    fn has_projected(&self, key: &str, nested: bool) -> bool {
        (**self).has_projected(key, nested)
    }
    #[inline]
    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        (**self).write_projected(out, key, mode, written)
    }
}

impl<T: Project> Project for Option<T> {
    #[inline]
    fn is_js_null(&self) -> bool {
        self.as_ref().is_none_or(Project::is_js_null)
    }
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Some(value) => value.write_whole(out),
            None => {
                out.extend_from_slice(b"null");
                Ok(())
            }
        }
    }
    #[inline]
    fn has_projected(&self, key: &str, nested: bool) -> bool {
        self.as_ref()
            .is_some_and(|value| value.has_projected(key, nested))
    }
    #[inline]
    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        match self {
            Some(value) => value.write_projected(out, key, mode, written),
            None => Ok(()),
        }
    }
}

impl<T: Project> Project for [T] {
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        T::write_slice_whole(self, out)
    }

    #[inline]
    fn has_projected(&self, key: &str, nested: bool) -> bool {
        if key == "length" {
            return true;
        }
        javascript_array_index(key)
            .and_then(|i| usize::try_from(i).ok())
            .and_then(|i| self.get(i))
            .is_some_and(|elem| !nested || !elem.is_js_null())
    }

    #[inline]
    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        if key == "length" {
            return write_projected_value(out, key, &self.len(), mode, written);
        }
        if let Some(elem) = javascript_array_index(key)
            .and_then(|i| usize::try_from(i).ok())
            .and_then(|i| self.get(i))
        {
            write_projected_value(out, key, elem, mode, written)?;
        }
        Ok(())
    }
}

impl<T: Project> Project for Vec<T> {
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.as_slice().write_whole(out)
    }
    #[inline]
    fn has_projected(&self, key: &str, nested: bool) -> bool {
        self.as_slice().has_projected(key, nested)
    }
    #[inline]
    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        self.as_slice().write_projected(out, key, mode, written)
    }
}

impl<T: Project> Project for Arc<[T]> {
    #[inline]
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        (**self).write_whole(out)
    }
    #[inline]
    fn has_projected(&self, key: &str, nested: bool) -> bool {
        (**self).has_projected(key, nested)
    }
    #[inline]
    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        (**self).write_projected(out, key, mode, written)
    }
}

impl Project for serde_json::Value {
    #[inline]
    fn is_js_null(&self) -> bool {
        self.is_null()
    }

    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            serde_json::Value::Null => {
                out.extend_from_slice(b"null");
                Ok(())
            }
            serde_json::Value::Bool(v) => v.write_whole(out),
            serde_json::Value::Number(n) => {
                if let Some(v) = n.as_i64() {
                    v.write_whole(out)
                } else if let Some(v) = n.as_u64() {
                    write_integer(out, false, v);
                    Ok(())
                } else {
                    let v = n.as_f64().expect("JSON number");
                    vosu_osu_model::push_js_json_number(out, v);
                    Ok(())
                }
            }
            serde_json::Value::String(s) => s.write_whole(out),
            serde_json::Value::Array(items) => items.as_slice().write_whole(out),
            serde_json::Value::Object(map) => write_js_entries(out, map.iter()),
        }
    }

    fn has_projected(&self, key: &str, nested: bool) -> bool {
        match self {
            serde_json::Value::String(s) => s.has_projected(key, nested),
            serde_json::Value::Array(items) => items.as_slice().has_projected(key, nested),
            serde_json::Value::Object(map) => map
                .get(key)
                .is_some_and(|value| !nested || !value.is_js_null()),
            _ => false,
        }
    }

    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        match self {
            serde_json::Value::String(s) => s.write_projected(out, key, mode, written),
            serde_json::Value::Array(items) => {
                items.as_slice().write_projected(out, key, mode, written)
            }
            serde_json::Value::Object(map) => {
                if let Some(value) = map.get(key) {
                    write_projected_value(out, key, value, mode, written)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

struct ModSettings<'a>(&'a Mod);

impl Project for ModSettings<'_> {
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let Some(settings) = &self.0.settings else {
            out.extend_from_slice(b"null");
            return Ok(());
        };
        write_js_entries(out, settings.iter())
    }

    fn has_projected(&self, key: &str, nested: bool) -> bool {
        self.0
            .settings
            .as_ref()
            .and_then(|map| map.get(key))
            .is_some_and(|v| !nested || !v.is_js_null())
    }

    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        if let Some(value) = self.0.settings.as_ref().and_then(|map| map.get(key)) {
            write_projected_value(out, key, value, mode, written)?;
        }
        Ok(())
    }
}

impl Project for Mod {
    fn write_whole(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(b"{\"acronym\":");
        write_json_str(out, &self.acronym);
        if self.settings.is_some() {
            out.extend_from_slice(b",\"settings\":");
            ModSettings(self).write_whole(out)?;
        }
        out.push(b'}');
        Ok(())
    }

    fn has_projected(&self, key: &str, _nested: bool) -> bool {
        match key {
            "acronym" => true,
            "settings" => self.settings.is_some(),
            _ => false,
        }
    }

    fn write_projected(
        &self,
        out: &mut Vec<u8>,
        key: &str,
        mode: ProjectMode<'_>,
        written: &mut bool,
    ) -> io::Result<()> {
        match key {
            "acronym" => write_projected_value(out, key, &self.acronym, mode, written),
            "settings" if self.settings.is_some() => {
                write_projected_value(out, key, &ModSettings(self), mode, written)
            }
            _ => Ok(()),
        }
    }
}

impl_project_struct!(CalculateMods, |s| {
    "checksum" => s.checksum,
    "number" => s.number,
    "name" => s.name,
    "array" => s.array,
    "rate" => s.rate,
});

impl_project_struct!(RankedPlayUserInfo, |s| {
    "id" => s.id,
    "rating" => s.rating,
    "life" => s.life,
    "roundsWon" => s.rounds_won,
    "damageMultiplier" => s.damage_multiplier,
});

impl_project_struct!(RankedPlay, |s| {
    "stage" => i64::from(s.stage.value()),
    "currentRound" => s.current_round,
    "starRating" => s.star_rating,
    "damageMultiplier" => s.damage_multiplier,
    "activeUserId" => s.active_user_id,
    "winningUserId" => s.winning_user_id,
    "users" => s.users,
});

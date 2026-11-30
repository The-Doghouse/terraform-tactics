//! JSON Schemas for the authoring types (`GET /{kind}/schema`, §13.2, #278).
//!
//! `tt-content` derives `utoipa::ToSchema` on its authoring types behind its `openapi`
//! feature, so the schema follows the Rust types and their serde shapes. A schema here is a
//! standalone JSON Schema 2020-12 document: the type's own schema at the root, with every
//! referenced type under `$defs` (OpenAPI 3.1 schemas are JSON Schema).

use serde_json::{json, Value};
use utoipa::openapi::RefOr;
use utoipa::ToSchema;

/// The JSON Schema of `T`, standalone.
pub fn schema_of<T: ToSchema>() -> Value {
    let mut deps: Vec<(String, RefOr<utoipa::openapi::schema::Schema>)> = Vec::new();
    T::schemas(&mut deps);
    let mut defs = serde_json::Map::new();
    for (name, s) in deps {
        defs.insert(name, serde_json::to_value(s).unwrap_or_default());
    }
    let mut root = serde_json::to_value(T::schema()).unwrap_or_default();
    if let Value::Object(m) = &mut root {
        m.insert(
            "$schema".into(),
            json!("https://json-schema.org/draft/2020-12/schema"),
        );
        m.insert("title".into(), json!(T::name()));
        m.insert("$defs".into(), Value::Object(defs));
    }
    rewrite_refs(&mut root);
    root
}

/// The JSON type of a primitive the generic authoring types are instantiated with (utoipa
/// refers to `Weapon<f64>`'s `N` by name).
fn primitive(name: &str) -> Option<Value> {
    Some(match name {
        "f64" | "f32" => json!({ "type": "number" }),
        "u8" | "u16" | "u32" | "u64" | "usize" => json!({ "type": "integer", "minimum": 0 }),
        "i8" | "i16" | "i32" | "i64" | "isize" => json!({ "type": "integer" }),
        "bool" => json!({ "type": "boolean" }),
        "String" | "str" => json!({ "type": "string" }),
        _ => return None,
    })
}

/// OpenAPI component refs → local `$defs` refs (primitives inlined).
fn rewrite_refs(v: &mut Value) {
    match v {
        Value::Object(m) => {
            let target = m
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|r| r.strip_prefix("#/components/schemas/"))
                .map(str::to_owned);
            if let Some(name) = target {
                match primitive(&name) {
                    Some(p) => {
                        m.remove("$ref");
                        if let Value::Object(pm) = p {
                            m.extend(pm);
                        }
                    }
                    None => {
                        m.insert("$ref".into(), json!(format!("#/$defs/{name}")));
                    }
                }
            }
            for x in m.values_mut() {
                rewrite_refs(x);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(rewrite_refs),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A small JSON Schema checker (types, required, properties, items, refs, enums,
    /// oneOf/anyOf/allOf, additionalProperties for maps): enough to show the schema matches
    /// the real serde shapes. `Err` names the first mismatch's path.
    fn check(schema: &Value, root: &Value, v: &Value, path: &str) -> Result<(), String> {
        if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
            let name = r.trim_start_matches("#/$defs/");
            let s = root["$defs"]
                .get(name)
                .ok_or(format!("{path}: missing $def {name}"))?;
            return check(s, root, v, path);
        }
        if let Some(alts) = schema
            .get("oneOf")
            .or(schema.get("anyOf"))
            .and_then(Value::as_array)
        {
            let mut errs = Vec::new();
            for a in alts {
                match check(a, root, v, path) {
                    Ok(()) => return Ok(()),
                    Err(e) => errs.push(e),
                }
            }
            return Err(format!(
                "{path}: matches no alternative ({})",
                errs.join(" | ")
            ));
        }
        if let Some(all) = schema.get("allOf").and_then(Value::as_array) {
            for a in all {
                check(a, root, v, path)?;
            }
        }
        if let Some(e) = schema.get("enum").and_then(Value::as_array) {
            if !e.contains(v) {
                return Err(format!("{path}: {v} not in {e:?}"));
            }
        }
        let ty_ok = |t: &str| match t {
            "object" => v.is_object(),
            "array" => v.is_array(),
            "string" => v.is_string(),
            "integer" => v.is_i64() || v.is_u64(),
            "number" => v.is_number(),
            "boolean" => v.is_boolean(),
            "null" => v.is_null(),
            _ => true,
        };
        match schema.get("type") {
            Some(Value::String(t)) if !ty_ok(t) => return Err(format!("{path}: {v} isn't {t}")),
            Some(Value::Array(ts)) if !ts.iter().filter_map(Value::as_str).any(ty_ok) => {
                return Err(format!("{path}: {v} isn't any of {ts:?}"))
            }
            _ => {}
        }
        if let Value::Object(obj) = v {
            for r in schema
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let k = r.as_str().unwrap_or("");
                if !obj.contains_key(k) {
                    return Err(format!("{path}: missing required {k}"));
                }
            }
            let props = schema.get("properties").and_then(Value::as_object);
            for (k, x) in obj {
                match props.and_then(|p| p.get(k)) {
                    Some(s) => check(s, root, x, &format!("{path}.{k}"))?,
                    None => {
                        if let Some(ap) =
                            schema.get("additionalProperties").filter(|a| a.is_object())
                        {
                            check(ap, root, x, &format!("{path}.{k}"))?;
                        } else if props.is_some() {
                            return Err(format!("{path}: unexpected field {k}"));
                        }
                    }
                }
            }
        }
        if let (Value::Array(items), Some(s)) = (v, schema.get("items")) {
            for (i, x) in items.iter().enumerate() {
                check(s, root, x, &format!("{path}[{i}]"))?;
            }
        }
        Ok(())
    }

    fn all<T: ToSchema + serde::Serialize>(items: &[T], label: &str) {
        let s = schema_of::<T>();
        assert_eq!(s["$schema"], "https://json-schema.org/draft/2020-12/schema");
        assert!(!s.to_string().contains("#/components/"), "refs rewritten");
        for it in items {
            let v = serde_json::to_value(it).expect("json");
            if let Err(e) = check(&s, &s, &v, label) {
                panic!("{label} {} doesn't match its schema: {e}", v["id"]);
            }
        }
    }

    #[test]
    fn every_shipped_item_matches_its_schema() {
        use tt_content::load as l;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        all(&l::read_weapons(&root).expect("weapons"), "weapon");
        all(&l::read_vehicles(&root).expect("vehicles"), "vehicle");
        all(&l::read_effects(&root).expect("effects"), "effect");
        all(&l::read_themes(&root).expect("themes"), "theme");
        all(&l::read_schemes(&root).expect("schemes"), "scheme");
        all(&l::read_teams(&root).expect("teams"), "team");
    }

    #[test]
    fn a_wrong_shape_fails_the_checker() {
        // The checker is strict enough to catch a renamed field.
        let s = schema_of::<tt_content::vehicle::VehicleDef>();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let v = tt_content::load::read_vehicles(&root).expect("vehicles");
        let mut bad = serde_json::to_value(&v[0]).expect("json");
        let o = bad.as_object_mut().expect("object");
        let r = o.remove("radiusPx").expect("radiusPx");
        o.insert("radius_px".into(), r);
        assert!(check(&s, &s, &bad, "vehicle").is_err());
    }
}

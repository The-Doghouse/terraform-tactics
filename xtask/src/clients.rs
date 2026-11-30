//! `cargo xtask gen-clients [--check]` (§13.1, #62): typed TypeScript and Python clients
//! generated from `docs/openapi.json`, with no dependencies (TS: `fetch`; Python: `urllib`).
//!
//! - `clients/ts/terraform_tactics.ts`: an interface per schema, and a `Client` class with
//!   one async method per operation (`operationId` in camelCase). It uses only erasable TS
//!   syntax, so Node runs it directly with type stripping.
//! - `clients/python/terraform_tactics.py`: a `TypedDict` per schema, and a `Client` class
//!   with one method per operation (`operationId` in snake_case).
//!
//! Errors raise `ApiError` with the status and the RFC 9457 problem body. JSON bodies are
//! sent as given; `application/octet-stream` and multipart bodies are raw bytes and a
//! `FormData`/dict of parts. `--check` fails if the committed clients are stale.

use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::fmt::Write as _;
use std::path::Path;

/// One operation, flattened.
struct Op {
    id: String,
    method: String,
    path: String,
    summary: String,
    path_params: Vec<String>,
    query: Vec<(String, String, bool)>, // name, schema, required
    body: Option<String>,               // content type
    ok: Response,
}

enum Response {
    Json(Value),
    Bytes,
    Empty,
}

fn ops(spec: &Value) -> Vec<Op> {
    let mut out = Vec::new();
    let Some(paths) = spec["paths"].as_object() else {
        return out;
    };
    for (path, item) in paths {
        let Some(item) = item.as_object() else {
            continue;
        };
        for (method, op) in item {
            let id = op["operationId"].as_str().unwrap_or("op").to_owned();
            let summary = op["summary"]
                .as_str()
                .or(op["description"].as_str())
                .unwrap_or("")
                .lines()
                .next()
                .unwrap_or("")
                .to_owned();
            let mut path_params = Vec::new();
            let mut query = Vec::new();
            for p in op["parameters"].as_array().into_iter().flatten() {
                let name = p["name"].as_str().unwrap_or("").to_owned();
                match p["in"].as_str() {
                    Some("path") => path_params.push(name),
                    Some("query") => query.push((
                        name,
                        ts_type(&p["schema"]),
                        p["required"].as_bool().unwrap_or(false),
                    )),
                    _ => {}
                }
            }
            let body = op["requestBody"]["content"]
                .as_object()
                .and_then(|c| c.keys().next().cloned());
            let mut ok = Response::Empty;
            if let Some(rs) = op["responses"].as_object() {
                if let Some((_, r)) = rs.iter().find(|(code, _)| code.starts_with('2')) {
                    if let Some(c) = r["content"].as_object() {
                        ok = match c.get("application/json") {
                            Some(j) => Response::Json(j["schema"].clone()),
                            None => Response::Bytes,
                        };
                    }
                }
            }
            out.push(Op {
                id,
                method: method.to_uppercase(),
                path: path.clone(),
                summary,
                path_params,
                query,
                body,
                ok,
            });
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn camel(s: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for c in s.chars() {
        if c == '_' || c == '-' {
            up = true;
        } else if up {
            out.extend(c.to_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn snake(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_uppercase() {
            if !out.is_empty() {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn ref_name(r: &str) -> &str {
    r.rsplit('/').next().unwrap_or(r)
}

/// A TypeScript type for a schema.
fn ts_type(s: &Value) -> String {
    if let Some(r) = s["$ref"].as_str() {
        return ref_name(r).to_owned();
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(alts) = s[key].as_array() {
            return alts.iter().map(ts_type).collect::<Vec<_>>().join(" | ");
        }
    }
    if let Some(e) = s["enum"].as_array() {
        return e
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(" | ");
    }
    let one = |t: &str| -> String {
        match t {
            "string" => "string".into(),
            "integer" | "number" => "number".into(),
            "boolean" => "boolean".into(),
            "null" => "null".into(),
            "array" => format!("Array<{}>", ts_type(&s["items"])),
            "object" => match s["properties"].as_object() {
                Some(_) => ts_object(s, 0),
                None => "Record<string, unknown>".into(),
            },
            _ => "unknown".into(),
        }
    };
    match &s["type"] {
        Value::String(t) => one(t),
        Value::Array(ts) => ts
            .iter()
            .filter_map(Value::as_str)
            .map(one)
            .collect::<Vec<_>>()
            .join(" | "),
        _ if s.as_object().is_some_and(|o| o.is_empty()) => "unknown".into(),
        _ => "unknown".into(),
    }
}

fn ts_object(s: &Value, indent: usize) -> String {
    let pad = "  ".repeat(indent + 1);
    let required: Vec<&str> = s["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut out = String::from("{\n");
    for (k, v) in s["properties"].as_object().into_iter().flatten() {
        if let Some(d) = v["description"].as_str() {
            let _ = writeln!(
                out,
                "{pad}/** {} */",
                d.lines().next().unwrap_or("").replace("*/", "* /")
            );
        }
        let opt = if required.contains(&k.as_str()) {
            ""
        } else {
            "?"
        };
        let _ = writeln!(out, "{pad}{k}{opt}: {};", ts_type(v));
    }
    out.push_str(&"  ".repeat(indent));
    out.push('}');
    out
}

/// A Python type hint for a schema.
fn py_type(s: &Value) -> String {
    if let Some(r) = s["$ref"].as_str() {
        return format!("\"{}\"", ref_name(r));
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(alts) = s[key].as_array() {
            return format!(
                "Union[{}]",
                alts.iter().map(py_type).collect::<Vec<_>>().join(", ")
            );
        }
    }
    if s["enum"].is_array() {
        return "str".into();
    }
    let one = |t: &str| -> String {
        match t {
            "string" => "str".into(),
            "integer" => "int".into(),
            "number" => "float".into(),
            "boolean" => "bool".into(),
            "null" => "None".into(),
            "array" => format!("List[{}]", py_type(&s["items"])),
            _ => "Dict[str, Any]".into(),
        }
    };
    match &s["type"] {
        Value::String(t) => one(t),
        Value::Array(ts) => {
            let parts: Vec<String> = ts.iter().filter_map(Value::as_str).map(one).collect();
            if parts.len() == 1 {
                parts[0].clone()
            } else {
                format!("Union[{}]", parts.join(", "))
            }
        }
        _ => "Any".into(),
    }
}

const HEADER_TS: &str =
    "// Generated by `cargo xtask gen-clients` from docs/openapi.json. Do not edit.\n";
const HEADER_PY: &str =
    "# Generated by `cargo xtask gen-clients` from docs/openapi.json. Do not edit.\n";

fn ts_client(spec: &Value) -> String {
    let mut o = String::from(HEADER_TS);
    let title = spec["info"]["title"].as_str().unwrap_or("API");
    let version = spec["info"]["version"].as_str().unwrap_or("");
    let _ = writeln!(o, "// {title} API client, spec version {version}.\n");
    for (name, s) in spec["components"]["schemas"]
        .as_object()
        .into_iter()
        .flatten()
    {
        if let Some(d) = s["description"].as_str() {
            let _ = writeln!(
                o,
                "/** {} */",
                d.lines().next().unwrap_or("").replace("*/", "* /")
            );
        }
        if s["properties"].is_object() {
            let _ = writeln!(o, "export interface {name} {}\n", ts_object(s, 0));
        } else {
            let _ = writeln!(o, "export type {name} = {};\n", ts_type(s));
        }
    }
    o.push_str(
        r#"/** An error response: the HTTP status and its RFC 9457 problem, if any. */
export class ApiError extends Error {
  readonly status: number;
  readonly problem: Problem | null;
  constructor(status: number, problem: Problem | null) {
    super(problem?.detail ?? problem?.title ?? `HTTP ${status}`);
    this.status = status;
    this.problem = problem;
  }
}

type Query = Record<string, string | number | boolean | undefined>;

/** The service. Pass the bearer token the host printed (or none with --insecure-local). */
export class Client {
  readonly baseUrl: string;
  readonly token: string | undefined;
  constructor(baseUrl: string, token?: string) {
    this.baseUrl = baseUrl.replace(/\/$/, "");
    this.token = token;
  }

  private async request(
    method: string,
    path: string,
    opts: { query?: Query; json?: unknown; bytes?: Uint8Array; form?: FormData; idempotencyKey?: string; binary?: boolean } = {},
  ): Promise<any> {
    const url = new URL(this.baseUrl + path);
    for (const [k, v] of Object.entries(opts.query ?? {})) {
      if (v !== undefined) url.searchParams.set(k, String(v));
    }
    const headers: Record<string, string> = {};
    if (this.token) headers["authorization"] = `Bearer ${this.token}`;
    if (opts.idempotencyKey) headers["idempotency-key"] = opts.idempotencyKey;
    let body: BodyInit | undefined;
    if (opts.json !== undefined) {
      headers["content-type"] = "application/json";
      body = JSON.stringify(opts.json);
    } else if (opts.bytes) {
      headers["content-type"] = "application/octet-stream";
      body = opts.bytes as unknown as BodyInit;
    } else if (opts.form) {
      body = opts.form;
    }
    const r = await fetch(url, { method, headers, body });
    if (!r.ok) {
      let problem: Problem | null = null;
      try {
        problem = (await r.json()) as Problem;
      } catch {
        problem = null;
      }
      throw new ApiError(r.status, problem);
    }
    if (r.status === 204) return undefined;
    if (opts.binary) return new Uint8Array(await r.arrayBuffer());
    return r.json();
  }
"#,
    );
    for op in ops(spec) {
        let name = camel(&op.id);
        let mut args: Vec<String> = op
            .path_params
            .iter()
            .map(|p| format!("{}: string", camel(p)))
            .collect();
        let body_ts = match op.body.as_deref() {
            Some("application/json") => Some("json: unknown"),
            Some("application/octet-stream") => Some("bytes: Uint8Array"),
            Some(ct) if ct.starts_with("multipart/") => Some("form: FormData"),
            Some(_) => Some("json: unknown"),
            None => None,
        };
        if let Some(b) = body_ts {
            args.push(b.into());
        }
        if !op.query.is_empty() {
            let fields: Vec<String> = op
                .query
                .iter()
                .map(|(n, t, req)| format!("{n}{}: {t}", if *req { "" } else { "?" }))
                .collect();
            args.push(format!("query: {{ {} }} = {{}}", fields.join("; ")));
        }
        let mutating = matches!(op.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
        if mutating {
            args.push("idempotencyKey?: string".into());
        }
        let ret = match &op.ok {
            Response::Json(s) => ts_type(s),
            Response::Bytes => "Uint8Array".into(),
            Response::Empty => "void".into(),
        };
        let mut path = op.path.clone();
        for p in &op.path_params {
            path = path.replace(
                &format!("{{{p}}}"),
                &format!("${{encodeURIComponent({})}}", camel(p)),
            );
        }
        let mut opts = Vec::new();
        if !op.query.is_empty() {
            opts.push("query".to_owned());
        }
        match op.body.as_deref() {
            Some("application/octet-stream") => opts.push("bytes".into()),
            Some(ct) if ct.starts_with("multipart/") => opts.push("form".into()),
            Some(_) => opts.push("json".into()),
            None => {}
        }
        if mutating {
            opts.push("idempotencyKey".into());
        }
        if matches!(op.ok, Response::Bytes) {
            opts.push("binary: true".into());
        }
        let _ = writeln!(
            o,
            "\n  /** {} (`{} {}`) */",
            op.summary.replace("*/", "* /"),
            op.method,
            op.path
        );
        let _ = writeln!(
            o,
            "  async {name}({}): Promise<{ret}> {{\n    return this.request(\"{}\", `{path}`, {{ {} }});\n  }}",
            args.join(", "),
            op.method,
            opts.join(", ")
        );
    }
    o.push_str("}\n");
    o
}

fn py_client(spec: &Value) -> String {
    let mut o = String::from(HEADER_PY);
    let title = spec["info"]["title"].as_str().unwrap_or("API");
    let version = spec["info"]["version"].as_str().unwrap_or("");
    let _ = writeln!(
        o,
        "\"\"\"{title} API client, spec version {version}. Standard library only.\"\"\"\n"
    );
    o.push_str(
        "from __future__ import annotations\n\nimport json\nimport urllib.error\nimport urllib.parse\nimport urllib.request\nimport uuid\nfrom typing import Any, Dict, List, Optional, TypedDict, Union\n\n",
    );
    for (name, s) in spec["components"]["schemas"]
        .as_object()
        .into_iter()
        .flatten()
    {
        if let Some(props) = s["properties"].as_object() {
            // The functional form: field names like `def` are Python keywords.
            if let Some(d) = s["description"].as_str() {
                let _ = writeln!(o, "# {}", d.lines().next().unwrap_or(""));
            }
            let _ = writeln!(o, "{name} = TypedDict(\"{name}\", {{");
            for (k, v) in props {
                let _ = writeln!(o, "    \"{k}\": {},", py_type(v));
            }
            o.push_str("}, total=False)\n\n");
        } else {
            let _ = writeln!(o, "{name} = {}\n", py_type(s).trim_matches('"'));
        }
    }
    o.push_str(
        r#"
class ApiError(Exception):
    """An error response: the HTTP status and its RFC 9457 problem, if any."""

    def __init__(self, status: int, problem: Optional[Dict[str, Any]]):
        detail = (problem or {}).get("detail") or (problem or {}).get("title") or f"HTTP {status}"
        super().__init__(detail)
        self.status = status
        self.problem = problem


class Client:
    """The service. Pass the bearer token the host printed (or none with --insecure-local)."""

    def __init__(self, base_url: str, token: Optional[str] = None, timeout: float = 60.0):
        self.base_url = base_url.rstrip("/")
        self.token = token
        self.timeout = timeout

    def _request(self, method: str, path: str, query: Optional[Dict[str, Any]] = None,
                 json_body: Any = None, data: Optional[bytes] = None,
                 form: Optional[Dict[str, Any]] = None, idempotency_key: Optional[str] = None,
                 binary: bool = False) -> Any:
        url = self.base_url + path
        q = {k: (str(v).lower() if isinstance(v, bool) else v) for k, v in (query or {}).items() if v is not None}
        if q:
            url += "?" + urllib.parse.urlencode(q)
        headers: Dict[str, str] = {}
        if self.token:
            headers["authorization"] = f"Bearer {self.token}"
        if idempotency_key:
            headers["idempotency-key"] = idempotency_key
        body = None
        if json_body is not None:
            headers["content-type"] = "application/json"
            body = json.dumps(json_body).encode()
        elif data is not None:
            headers["content-type"] = "application/octet-stream"
            body = data
        elif form is not None:
            boundary = uuid.uuid4().hex
            parts = []
            for name, value in form.items():
                if isinstance(value, tuple):  # (filename, bytes, content type)
                    fname, content, ctype = value
                    head = f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"; filename="{fname}"\r\nContent-Type: {ctype}\r\n\r\n'
                    parts.append(head.encode() + content + b"\r\n")
                else:
                    text = value if isinstance(value, str) else json.dumps(value)
                    parts.append(f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{text}\r\n'.encode())
            body = b"".join(parts) + f"--{boundary}--\r\n".encode()
            headers["content-type"] = f"multipart/form-data; boundary={boundary}"
        req = urllib.request.Request(url, data=body, method=method, headers=headers)
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as r:
                raw = r.read()
                if r.status == 204 or not raw:
                    return None
                return raw if binary else json.loads(raw)
        except urllib.error.HTTPError as e:
            raw = e.read()
            try:
                problem = json.loads(raw) if raw else None
            except ValueError:
                problem = None
            raise ApiError(e.code, problem) from None
"#,
    );
    for op in ops(spec) {
        let name = snake(&op.id);
        let mut args: Vec<String> = vec!["self".into()];
        args.extend(op.path_params.iter().map(|p| format!("{}: str", snake(p))));
        match op.body.as_deref() {
            Some("application/octet-stream") => args.push("data: bytes".into()),
            Some(ct) if ct.starts_with("multipart/") => args.push("form: Dict[str, Any]".into()),
            Some(_) => args.push("body: Any".into()),
            None => {}
        }
        let mutating = matches!(op.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
        let kw: Vec<String> = op
            .query
            .iter()
            .map(|(n, _, _)| format!("{n}: Any = None"))
            .chain(mutating.then(|| "idempotency_key: Optional[str] = None".to_owned()))
            .collect();
        if !kw.is_empty() {
            args.push("*".into());
            args.extend(kw);
        }
        let ret = match &op.ok {
            Response::Json(s) => py_type(s),
            Response::Bytes => "bytes".into(),
            Response::Empty => "None".into(),
        };
        let mut path = op.path.clone();
        for p in &op.path_params {
            path = path.replace(
                &format!("{{{p}}}"),
                &format!("{{urllib.parse.quote({}, safe='')}}", snake(p)),
            );
        }
        let mut call = vec![format!("\"{}\"", op.method), format!("f\"{path}\"")];
        if !op.query.is_empty() {
            let q: Vec<String> = op
                .query
                .iter()
                .map(|(n, _, _)| format!("\"{n}\": {n}"))
                .collect();
            call.push(format!("query={{{}}}", q.join(", ")));
        }
        match op.body.as_deref() {
            Some("application/octet-stream") => call.push("data=data".into()),
            Some(ct) if ct.starts_with("multipart/") => call.push("form=form".into()),
            Some(_) => call.push("json_body=body".into()),
            None => {}
        }
        if mutating {
            call.push("idempotency_key=idempotency_key".into());
        }
        if matches!(op.ok, Response::Bytes) {
            call.push("binary=True".into());
        }
        let _ = writeln!(
            o,
            "\n    def {name}({}) -> {}:",
            args.join(", "),
            ret.trim_matches('"')
        );
        let _ = writeln!(
            o,
            "        \"\"\"{} (`{} {}`)\"\"\"",
            op.summary.replace('"', "'"),
            op.method,
            op.path
        );
        let _ = writeln!(o, "        return self._request({})", call.join(", "));
    }
    o
}

/// Write (or with `--check`, compare) both clients.
pub fn run(root: &Path, args: &[String]) -> Result<()> {
    crate::strict_args("gen-clients", args, &[], &["--check"])?;
    let spec_path = root.join("docs/openapi.json");
    let spec: Value = serde_json::from_str(
        &std::fs::read_to_string(&spec_path).with_context(|| spec_path.display().to_string())?,
    )?;
    let outputs = [
        (
            root.join("clients/ts/terraform_tactics.ts"),
            ts_client(&spec),
        ),
        (
            root.join("clients/python/terraform_tactics.py"),
            py_client(&spec),
        ),
    ];
    let check = args.iter().any(|a| a == "--check");
    let mut stale = Vec::new();
    for (path, text) in &outputs {
        if check {
            if std::fs::read_to_string(path).unwrap_or_default() != *text {
                stale.push(path.display().to_string());
            }
        } else {
            if let Some(d) = path.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::write(path, text).with_context(|| path.display().to_string())?;
            println!("gen-clients: wrote {}", path.display());
        }
    }
    if !stale.is_empty() {
        bail!(
            "stale generated clients: {} (run `cargo xtask gen-clients` and commit)",
            stale.join(", ")
        );
    }
    if check {
        println!("gen-clients: clients are up to date");
    }
    Ok(())
}

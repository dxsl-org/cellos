// SPDX-License-Identifier: Apache-2.0
//! Brokerless Varlink (`UTF-8 JSON + 0x00`) parser, serializer, and built-in
//! `org.varlink.service` introspection (`GetInfo`, `GetInterfaceDescription`).
//!
//! Enforces `MAX_VARLINK_MSG_BYTES = 16 KiB` and `MAX_JSON_DEPTH = 16`.

#![forbid(unsafe_code)]

use wire::c2c_schema::{render_varlink_idl_guest, InterfaceDescriptor};

/// Hard ceiling on a single NUL-delimited Varlink JSON message (`16 KiB`).
pub const MAX_VARLINK_MSG_BYTES: usize = 16 * 1024;
/// Hard ceiling on JSON object/array nesting depth.
pub const MAX_JSON_DEPTH: usize = 16;

pub const VARLINK_SERVICE_IFACE: &str = "org.varlink.service";
pub const ERR_IFACE_NOT_FOUND: &str = "org.varlink.service.InterfaceNotFound";
pub const ERR_METHOD_NOT_FOUND: &str = "org.varlink.service.MethodNotFound";
pub const ERR_INVALID_PARAM: &str = "org.varlink.service.InvalidParameter";
pub const ERR_C2C_REFUSED: &str = "org.cellos.c2c.Refused";
pub const ERR_C2C_UNCERTAIN: &str = "org.cellos.c2c.Uncertain";

const VARLINK_SERVICE_IDL: &str = "\
interface org.varlink.service

method GetInfo () -> (
  vendor: string,
  product: string,
  version: string,
  url: string,
  interfaces: []string
)

method GetInterfaceDescription (interface: string) -> (description: string)

error InterfaceNotFound (interface: string)
error MethodNotFound (method: string)
error MethodNotImplemented (method: string)
error InvalidParameter (parameter: string)
error PermissionDenied ()
";

/// Bounded JSON value representation for Varlink messages.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

/// Parsed inbound Varlink client call.
#[derive(Clone, Debug, PartialEq)]
pub struct VarlinkRequest {
    pub method: String,
    pub parameters: Vec<(String, JsonValue)>,
    pub oneway: bool,
    pub more: bool,
    pub upgrade: bool,
}

/// Outbound Varlink reply serialized as `UTF-8 JSON + 0x00`.
#[derive(Clone, Debug, PartialEq)]
pub struct VarlinkReply {
    pub parameters: Option<Vec<(String, JsonValue)>>,
    pub continues: bool,
    pub error: Option<String>,
}

impl VarlinkReply {
    pub fn ok(parameters: Vec<(String, JsonValue)>, continues: bool) -> Self {
        Self {
            parameters: Some(parameters),
            continues,
            error: None,
        }
    }

    pub fn err(error_name: impl Into<String>, parameters: Vec<(String, JsonValue)>) -> Self {
        Self {
            parameters: Some(parameters),
            continues: false,
            error: Some(error_name.into()),
        }
    }

    /// Serialize into Varlink wire bytes (`JSON` followed by trailing `0x00`).
    pub fn encode_nul_terminated(&self) -> Vec<u8> {
        let mut obj = Vec::with_capacity(3);
        if let Some(err) = &self.error {
            obj.push(("error".to_string(), JsonValue::String(err.clone())));
        }
        if let Some(params) = &self.parameters {
            obj.push(("parameters".to_string(), JsonValue::Object(params.clone())));
        }
        if self.continues {
            obj.push(("continues".to_string(), JsonValue::Bool(true)));
        }
        let mut s = String::with_capacity(128);
        write_json_value(&JsonValue::Object(obj), &mut s);
        let mut bytes = s.into_bytes();
        bytes.push(0x00);
        bytes
    }
}

/// Handle `org.varlink.service.GetInfo` and `GetInterfaceDescription` locally from the allowed catalog.
pub fn handle_org_varlink_service(
    method_short: &str,
    params: &[(String, JsonValue)],
    exported: &[&'static InterfaceDescriptor],
) -> VarlinkReply {
    match method_short {
        "GetInfo" => {
            let mut ifaces = Vec::with_capacity(1 + exported.len());
            ifaces.push(JsonValue::String(VARLINK_SERVICE_IFACE.to_string()));
            for desc in exported {
                ifaces.push(JsonValue::String(desc.name.to_string()));
            }
            VarlinkReply::ok(
                vec![
                    (
                        "vendor".to_string(),
                        JsonValue::String("Cellos".to_string()),
                    ),
                    (
                        "product".to_string(),
                        JsonValue::String("cellos-guest-bridge".to_string()),
                    ),
                    (
                        "version".to_string(),
                        JsonValue::String("0.1.0".to_string()),
                    ),
                    (
                        "url".to_string(),
                        JsonValue::String("https://cellos.local".to_string()),
                    ),
                    ("interfaces".to_string(), JsonValue::Array(ifaces)),
                ],
                false,
            )
        }
        "GetInterfaceDescription" => {
            let Some(iface_name) = params.iter().find_map(|(k, v)| {
                if k == "interface" {
                    if let JsonValue::String(s) = v {
                        Some(s.as_str())
                    } else {
                        None
                    }
                } else {
                    None
                }
            }) else {
                return VarlinkReply::err(
                    ERR_INVALID_PARAM,
                    vec![(
                        "parameter".to_string(),
                        JsonValue::String("interface".to_string()),
                    )],
                );
            };
            if iface_name == VARLINK_SERVICE_IFACE {
                return VarlinkReply::ok(
                    vec![(
                        "description".to_string(),
                        JsonValue::String(VARLINK_SERVICE_IDL.to_string()),
                    )],
                    false,
                );
            }
            if let Some(desc) = exported.iter().copied().find(|d| d.name == iface_name) {
                return VarlinkReply::ok(
                    vec![(
                        "description".to_string(),
                        JsonValue::String(render_varlink_idl_guest(desc)),
                    )],
                    false,
                );
            }
            VarlinkReply::err(
                ERR_IFACE_NOT_FOUND,
                vec![(
                    "interface".to_string(),
                    JsonValue::String(iface_name.to_string()),
                )],
            )
        }
        other => VarlinkReply::err(
            ERR_METHOD_NOT_FOUND,
            vec![("method".to_string(), JsonValue::String(other.to_string()))],
        ),
    }
}

/// Parse one NUL-stripped Varlink JSON call frame.
pub fn parse_varlink_request(raw: &[u8]) -> Result<VarlinkRequest, &'static str> {
    if raw.is_empty() || raw.len() > MAX_VARLINK_MSG_BYTES {
        return Err("message size out of bounds");
    }
    let text = core::str::from_utf8(raw).map_err(|_| "invalid UTF-8")?;
    let val = parse_json_str(text)?;
    let JsonValue::Object(fields) = val else {
        return Err("top-level Varlink message must be a JSON object");
    };

    let mut method: Option<String> = None;
    let mut parameters: Vec<(String, JsonValue)> = Vec::new();
    let mut oneway = false;
    let mut more = false;
    let mut upgrade = false;

    for (k, v) in fields {
        match k.as_str() {
            "method" => match v {
                JsonValue::String(s) if !s.is_empty() => method = Some(s),
                _ => return Err("invalid 'method' field"),
            },
            "parameters" => match v {
                JsonValue::Object(obj) => parameters = obj,
                JsonValue::Null => {}
                _ => return Err("'parameters' must be a JSON object"),
            },
            "oneway" => match v {
                JsonValue::Bool(b) => oneway = b,
                _ => return Err("'oneway' must be a boolean"),
            },
            "more" => match v {
                JsonValue::Bool(b) => more = b,
                _ => return Err("'more' must be a boolean"),
            },
            "upgrade" => match v {
                JsonValue::Bool(b) => upgrade = b,
                _ => return Err("'upgrade' must be a boolean"),
            },
            _ => return Err("unknown top-level Varlink field"),
        }
    }

    let Some(method) = method else {
        return Err("missing 'method' field");
    };
    if (usize::from(oneway) + usize::from(more) + usize::from(upgrade)) > 1 {
        return Err("oneway, more, and upgrade flags are mutually exclusive");
    }
    Ok(VarlinkRequest {
        method,
        parameters,
        oneway,
        more,
        upgrade,
    })
}

pub fn write_json_value(val: &JsonValue, out: &mut String) {
    match val {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Int(i) => out.push_str(&i.to_string()),
        JsonValue::Float(f) => {
            if f.is_finite() {
                out.push_str(&f.to_string());
            } else {
                out.push_str("null");
            }
        }
        JsonValue::String(s) => {
            out.push('"');
            for ch in s.chars() {
                match ch {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 => {
                        out.push_str(&format!("\\u{:04x}", c as u32));
                    }
                    c => out.push(c),
                }
            }
            out.push('"');
        }
        JsonValue::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_json_value(item, out);
            }
            out.push(']');
        }
        JsonValue::Object(fields) => {
            out.push('{');
            for (idx, (k, v)) in fields.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_json_value(&JsonValue::String(k.clone()), out);
                out.push(':');
                write_json_value(v, out);
            }
            out.push('}');
        }
    }
}

pub fn parse_json_str(text: &str) -> Result<JsonValue, &'static str> {
    let mut parser = JsonParser {
        bytes: text.as_bytes(),
        pos: 0,
    };
    let val = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("trailing characters in JSON");
    }
    Ok(val)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, &'static str> {
        if depth > MAX_JSON_DEPTH {
            return Err("JSON nesting depth exceeded 16");
        }
        self.skip_ws();
        let b = self.peek().ok_or("unexpected EOF in JSON")?;
        match b {
            b'n' => {
                self.expect_kw(b"null")?;
                Ok(JsonValue::Null)
            }
            b't' => {
                self.expect_kw(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            b'f' => {
                self.expect_kw(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            b'"' => self.parse_string().map(JsonValue::String),
            b'[' => self.parse_array(depth + 1),
            b'{' => self.parse_object(depth + 1),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err("invalid JSON token"),
        }
    }

    fn expect_kw(&mut self, kw: &[u8]) -> Result<(), &'static str> {
        if self.bytes.get(self.pos..self.pos + kw.len()) == Some(kw) {
            self.pos += kw.len();
            Ok(())
        } else {
            Err("invalid JSON keyword")
        }
    }

    fn parse_string(&mut self) -> Result<String, &'static str> {
        if self.peek() != Some(b'"') {
            return Err("expected '\"'");
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self.bytes.get(self.pos).ok_or("truncated string escape")?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex_slice = self
                                .bytes
                                .get(self.pos..self.pos + 4)
                                .ok_or("truncated \\uXXXX escape")?;
                            let hex_str = core::str::from_utf8(hex_slice)
                                .map_err(|_| "invalid hex escape")?;
                            let code = u32::from_str_radix(hex_str, 16)
                                .map_err(|_| "invalid hex escape")?;
                            let ch = char::from_u32(code).ok_or("invalid Unicode scalar")?;
                            self.pos += 4;
                            out.push(ch);
                        }
                        _ => return Err("unknown JSON escape"),
                    }
                }
                0x00..=0x1F => return Err("unescaped control character in JSON string"),
                _ => {
                    self.pos -= 1;
                    let rest = core::str::from_utf8(&self.bytes[self.pos..])
                        .map_err(|_| "invalid UTF-8")?;
                    let ch = rest.chars().next().ok_or("unexpected EOF")?;
                    self.pos += ch.len_utf8();
                    out.push(ch);
                }
            }
        }
        Err("unterminated JSON string")
    }

    fn parse_number(&mut self) -> Result<JsonValue, &'static str> {
        let start = self.pos;
        let mut is_float = false;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else if matches!(b, b'.' | b'e' | b'E' | b'+' | b'-') {
                is_float = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        let s = core::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| "invalid number")?;
        if !is_float {
            let v: i64 = s
                .parse()
                .map_err(|_| "integer overflow (Varlink int is i64)")?;
            Ok(JsonValue::Int(v))
        } else {
            let f: f64 = s.parse().map_err(|_| "invalid float")?;
            if !f.is_finite() {
                return Err("non-finite float");
            }
            Ok(JsonValue::Float(f))
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, &'static str> {
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err("expected ',' or ']' in array"),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, &'static str> {
        self.pos += 1; // '{'
        self.skip_ws();
        let mut fields = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(fields));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':' after object key");
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            if fields.iter().any(|(existing, _)| existing == &key) {
                return Err("duplicate JSON object key");
            }
            fields.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(fields));
                }
                _ => return Err("expected ',' or '}' in object"),
            }
        }
    }
}

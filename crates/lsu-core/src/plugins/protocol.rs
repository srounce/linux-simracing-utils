//! The API 2 wire format: one JSON object per line in each direction.

use serde::Deserialize;
use serde_json::Value;

use crate::frontend::Level;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageLevel {
    #[default]
    Info,
    Success,
    Warn,
    Error,
}

impl From<MessageLevel> for Level {
    fn from(level: MessageLevel) -> Self {
        match level {
            MessageLevel::Info => Level::Info,
            MessageLevel::Success => Level::Success,
            MessageLevel::Warn => Level::Warn,
            MessageLevel::Error => Level::Error,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PromptKind {
    Confirm,
    Input,
    Choice,
}

/// What a plugin sends.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    Result {
        key: String,
        #[serde(default)]
        value: String,
    },
    Message {
        #[serde(default)]
        level: MessageLevel,
        text: String,
    },
    Progress {
        text: String,
        #[serde(default)]
        current: Option<u64>,
        #[serde(default)]
        total: Option<u64>,
    },
    Prompt {
        id: u64,
        kind: PromptKind,
        text: String,
        #[serde(default)]
        default: Value,
        #[serde(default)]
        options: Vec<String>,
    },
}

impl Event {
    pub fn parse(line: &str) -> serde_json::Result<Self> {
        serde_json::from_str(line)
    }
}

/// The line that answers prompt `id`. The key order is fixed so a plugin can
/// match it without a JSON parser.
pub fn reply(id: u64, value: &Value) -> String {
    format!("{{\"id\":{id},\"value\":{value}}}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_events() {
        assert_eq!(
            Event::parse(r#"{"type":"result","key":"version","value":"1.0"}"#).unwrap(),
            Event::Result {
                key: "version".into(),
                value: "1.0".into()
            }
        );
        assert_eq!(
            Event::parse(r#"{"type":"progress","text":"step","current":1,"total":3}"#).unwrap(),
            Event::Progress {
                text: "step".into(),
                current: Some(1),
                total: Some(3)
            }
        );
        assert_eq!(
            Event::parse(r#"{"type":"message","text":"hi"}"#).unwrap(),
            Event::Message {
                level: MessageLevel::Info,
                text: "hi".into()
            }
        );
        assert!(matches!(
            Event::parse(
                r#"{"type":"prompt","id":2,"kind":"choice","text":"Pick","options":["a","b"],"default":0}"#
            ),
            Ok(Event::Prompt {
                id: 2,
                kind: PromptKind::Choice,
                ..
            })
        ));
        assert!(Event::parse(r#"{"type":"nope"}"#).is_err());
        assert!(Event::parse("not json").is_err());
    }

    #[test]
    fn replies_have_a_fixed_shape() {
        assert_eq!(reply(1, &Value::Bool(true)), r#"{"id":1,"value":true}"#);
        assert_eq!(
            reply(7, &Value::String("C:\\x \"y\"".into())),
            r#"{"id":7,"value":"C:\\x \"y\""}"#
        );
    }
}

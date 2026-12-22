//! Reads LexQ's answer to one attempt.

use crate::contract::{
    MAX_ERROR_CODE_LENGTH, MAX_MESSAGE_LENGTH, MAX_RESPONSE_BYTES, MAX_TRACE_ID_LENGTH,
};
use crate::error::{Error, Reason};
use crate::json;
use crate::result::Decision;
use crate::text::one_line;
use crate::value::{Object, Value};

/// LexQ's answer to one attempt.
pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) retry_after: Option<String>,
    /// The body, or `None` when it is larger than the client reads.
    pub(crate) body: Option<Vec<u8>>,
}

impl Answer {
    /// Returns the decision that the answer carries, or the error of an answer that is not a
    /// decision. The error lacks only the attempts and the idempotency key.
    pub(crate) fn read(&self) -> Result<Decision, Error> {
        let decision = self.read_body('\u{fffd}').and_then(|body| self.read_decision(body));
        let problem = match decision {
            Ok(decision) => return Ok(decision),
            Err(_) if (300..400).contains(&self.status) => {
                ", a redirect, which the client does not follow".to_owned()
            }
            Err(problem) => problem,
        };

        // An error message has a space in place of an unpaired surrogate, and a NUL becomes one.
        let body = self.read_body('\0').unwrap_or_default();
        let text = |object: &Object, name: &str| object.get(name)?.as_str().map(str::to_owned);
        let error_code =
            text(&body, "errorCode").filter(|code| is_token(code, MAX_ERROR_CODE_LENGTH));
        let mut message = format!("LexQ answered {}", self.status);
        if let Some(code) = &error_code {
            message.push(' ');
            message.push_str(code);
        }
        message.push_str(&problem);
        let said = one_line(&text(&body, "message").unwrap_or_default(), MAX_MESSAGE_LENGTH);
        if !said.is_empty() {
            message.push_str(": ");
            message.push_str(&said);
        }

        let mut error = Error::new(Reason::Response, message);
        error.0.status = Some(self.status);
        error.0.error_code = error_code;
        // Only an answer that reports a failure carries the trace ID of a failed execution.
        if text(&body, "result").is_some_and(|result| result == "ERROR") {
            let data = body.get("data").and_then(Value::as_object);
            error.0.trace_id = data
                .and_then(|data| text(data, "traceId"))
                .filter(|id| is_token(id, MAX_TRACE_ID_LENGTH));
        }
        Err(error)
    }

    /// Returns the JSON object in the body, or what keeps the client from reading one.
    fn read_body(&self, unpaired: char) -> Result<Object, String> {
        let Some(body) = &self.body else {
            return Err(format!(" with a body larger than {MAX_RESPONSE_BYTES} bytes"));
        };
        match json::read(body, unpaired) {
            Ok(Value::Object(object)) => Ok(object),
            Ok(_) => Err(" with JSON that is not an object".to_owned()),
            Err(unreadable) => Err(format!(" {unreadable}")),
        }
    }

    /// Returns the decision in the body, or what is wrong with the answer. That is "" when the
    /// status alone says that the call failed.
    fn read_decision(&self, mut body: Object) -> Result<Decision, String> {
        let succeeded = (200..300).contains(&self.status);
        if body.get("result").and_then(Value::as_str) != Some("SUCCESS") {
            let problem = if succeeded { " without result SUCCESS" } else { "" };
            return Err(problem.to_owned());
        }
        if !succeeded {
            return Err(" with result SUCCESS, which only a 2xx status can carry".to_owned());
        }
        match body.remove("data") {
            Some(Value::Object(data)) => Decision::read(data)
                .map_err(|problem| format!(" with result SUCCESS but a decision {problem}")),
            _ => Err(" with result SUCCESS but no data".to_owned()),
        }
    }
}

/// Reports whether the text is 1 to `longest` ASCII letters, digits, hyphens, or underscores, the
/// form of the error codes and the trace IDs that an error keeps.
fn is_token(text: &str, longest: usize) -> bool {
    let fits = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    (1..=longest).contains(&text.len()) && text.bytes().all(fits)
}

//! Sending a question to OpenAI, or to a local server that speaks its format.
//!
//! OpenAI has no Rust SDK of its own; `async-openai` is the one its docs
//! list. Requests are plain JSON, so that only the fields used here matter.

use std::time::Duration;

use async_openai::config::OpenAIConfig;
use async_openai::error::OpenAIError;
use async_openai::Client;
use serde_json::{json, Value};

use crate::provider::Server;
use crate::{prompt, Answer, Question, Reply};

/// Thinking included, so well above any answer.
const MAX_TOKENS: u32 = 16_000;
const TIMEOUT: Duration = Duration::from_secs(300);
/// A local server may load the model first, and may run it on the processor.
const LOCAL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

const NO_KEY: &str = "No OpenAI key was found. Set the OPENAI_API_KEY environment variable and \
    restart the app.";

type Api = Client<OpenAIConfig>;

pub async fn ask(model: &str, question: &Question) -> Result<Answer, String> {
    let key = std::env::var("OPENAI_API_KEY").unwrap_or_default();
    if key.trim().is_empty() {
        return Err(NO_KEY.into());
    }
    let config = OpenAIConfig::new().with_api_key(key.trim());
    let api = client(config, reqwest::Client::builder().timeout(TIMEOUT))?;
    let responses = api.responses();
    let sent = responses.create_byot(openai_request(model, question));
    let response: Value = sent.await.map_err(|e| explain(&e))?;
    read_openai(&response)
}

pub async fn ask_local(
    server: &Server,
    model: &str,
    question: &Question,
) -> Result<Answer, String> {
    if model.is_empty() {
        return Err(format!("Choose a model of {} first.", server.kind.name()));
    }
    let api = local(server, LOCAL_TIMEOUT)?;
    let chat = api.chat();
    let sent = chat.create_byot(local_request(model, question));
    let response: Value = sent.await.map_err(|e| explain_local(server, &e))?;
    read_local(&response)
}

/// The ids of the models a local server can answer with.
pub async fn models(server: &Server) -> Result<Vec<String>, String> {
    let api = local(server, Duration::from_secs(10))?;
    let list: Value = api
        .models()
        .list_byot()
        .await
        .map_err(|e| explain_local(server, &e))?;
    let ids = list["data"].as_array().into_iter().flatten();
    Ok(ids
        .filter_map(|m| m["id"].as_str())
        // These turn text into numbers and cannot answer.
        .filter(|id| !id.to_lowercase().contains("embed"))
        .map(String::from)
        .collect())
}

fn client(config: OpenAIConfig, http: reqwest::ClientBuilder) -> Result<Api, String> {
    let http = http
        // A key should reach the address it was meant for and no other.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("The request could not be started: {e}"))?;
    Ok(Client::build(http, config))
}

/// Everything the configuration would take from the environment is meant for
/// OpenAI, so all of it is replaced: a local server never gets OpenAI's key.
fn local(server: &Server, timeout: Duration) -> Result<Api, String> {
    let key = std::env::var(server.kind.key_variable()).unwrap_or_default();
    let key = if key.is_empty() { "none" } else { &key };
    let config = OpenAIConfig::new()
        .with_api_base(server.url.as_str())
        .with_api_key(key)
        .with_org_id("")
        .with_project_id("");
    client(
        config,
        reqwest::Client::builder().timeout(timeout).no_proxy(),
    )
}

fn talk(question: &Question) -> Vec<Value> {
    let mut messages = Vec::with_capacity(question.turns.len() * 2 + 1);
    for (asked, reply) in &question.turns {
        messages.push(json!({"role": "user", "content": asked}));
        messages.push(json!({"role": "assistant", "content": reply}));
    }
    messages.push(json!({"role": "user", "content": question.text}));
    messages
}

fn openai_request(model: &str, question: &Question) -> Value {
    json!({
        "model": model,
        "instructions": prompt::SYSTEM,
        "input": talk(question),
        "text": {"format": {
            "type": "json_schema", "name": "reply", "strict": true, "schema": schema(),
        }},
        "max_output_tokens": MAX_TOKENS,
        // The app sends the whole talk itself.
        "store": false,
    })
}

/// A number without a unit, or an option as the games write them: gears
/// `46//14*26//16`, ramps `35_50`, parts `Alcon_2349_H_4x38.1/41.3`. Local
/// models are held to it while they write; without it some put brackets or
/// quotes there.
const VALUE_PATTERN: &str =
    r"^(-?[0-9]+(\.[0-9]+)?([_/*]+[0-9]+)*|\(?[A-Za-z][A-Za-z0-9 ._:/*()+-]*)$";

fn local_schema() -> Value {
    let mut schema = schema();
    let value = "/properties/recommendations/items/properties/changes/items/properties/value";
    if let Some(value) = schema.pointer_mut(value) {
        value["pattern"] = VALUE_PATTERN.into();
    }
    schema
}

fn local_request(model: &str, question: &Question) -> Value {
    let mut messages = vec![json!({"role": "system", "content": prompt::SYSTEM})];
    messages.extend(talk(question));
    json!({
        "model": model,
        "messages": messages,
        "response_format": {"type": "json_schema", "json_schema": {
            "name": "reply", "strict": true, "schema": local_schema(),
        }},
        "max_tokens": MAX_TOKENS,
        "stream": false,
    })
}

/// The schema of [`Reply`] as strict mode wants it: in one piece, and with
/// every object closed.
fn schema() -> Value {
    fn close(value: &mut Value) {
        match value {
            Value::Object(object) => {
                if object.get("type").is_some_and(|t| t == "object") {
                    object.insert("additionalProperties".into(), false.into());
                }
                object.values_mut().for_each(close);
            }
            Value::Array(items) => items.iter_mut().for_each(close),
            _ => {}
        }
    }
    let settings = schemars::generate::SchemaSettings::draft2020_12().with(|s| {
        s.inline_subschemas = true;
        s.meta_schema = None;
    });
    let mut schema = settings.into_generator().into_root_schema_for::<Reply>();
    schema.remove("title");
    let mut schema = schema.to_value();
    close(&mut schema);
    schema
}

fn read_openai(response: &Value) -> Result<Answer, String> {
    if response["status"] == "incomplete" {
        return Err(match response["incomplete_details"]["reason"].as_str() {
            Some("max_output_tokens") => CUT_OFF.into(),
            Some("content_filter") => "OpenAI's filter stopped the answer.".into(),
            _ => INCOMPLETE.to_string(),
        });
    }
    if response["status"] != "completed" {
        return Err(response["error"]["message"]
            .as_str()
            .map_or(INCOMPLETE.into(), |m| format!("OpenAI answered: {m}")));
    }
    // Next to the message there are items for the model's thinking.
    let output = response["output"].as_array().into_iter().flatten();
    let parts: Vec<&Value> = output
        .filter(|item| item["type"] == "message")
        .flat_map(|item| item["content"].as_array().into_iter().flatten())
        .collect();
    if parts.iter().any(|part| part["type"] == "refusal") {
        return Err("The model declined to answer this.".into());
    }
    let text: String = parts.iter().filter_map(|p| p["text"].as_str()).collect();
    let usage = &response["usage"];
    answer(&text, &usage["input_tokens"], &usage["output_tokens"])
}

fn read_local(response: &Value) -> Result<Answer, String> {
    let choice = &response["choices"][0];
    match choice["finish_reason"].as_str() {
        Some("stop") => {}
        Some("length") => {
            return Err(format!(
                "{CUT_OFF} Loading the model with a longer context also helps."
            ))
        }
        _ => return Err(INCOMPLETE.into()),
    }
    let text = choice["message"]["content"].as_str().unwrap_or_default();
    // Some servers leave the thinking in front of the answer.
    let text = text.rsplit_once("</think>").map_or(text, |(_, rest)| rest);
    let usage = &response["usage"];
    answer(text, &usage["prompt_tokens"], &usage["completion_tokens"])
}

const CUT_OFF: &str = "The answer was too long and got cut off. Ask something narrower.";
const INCOMPLETE: &str = "The answer was not complete. Ask again.";

fn answer(text: &str, input: &Value, output: &Value) -> Result<Answer, String> {
    let reply: Reply = serde_json::from_str(text.trim())
        .map_err(|_| "The answer could not be read. Ask again, or try another model.")?;
    Ok(Answer {
        reply,
        input_tokens: input.as_u64().unwrap_or(0),
        output_tokens: output.as_u64().unwrap_or(0),
    })
}

fn explain(error: &OpenAIError) -> String {
    match error {
        OpenAIError::ApiError(e) => {
            let code = e.api_error.code.as_deref();
            match e.status_code.as_u16() {
                401 => "OpenAI did not accept the key in OPENAI_API_KEY.".into(),
                429 if code == Some("insufficient_quota") => {
                    "The OpenAI account has no credit left.".into()
                }
                429 => "OpenAI's rate limit is reached. Try again in a minute.".into(),
                500.. => "OpenAI is busy. Try again in a minute.".into(),
                _ => format!("OpenAI answered: {}", e.api_error.message),
            }
        }
        OpenAIError::Reqwest(e) if e.is_timeout() => "OpenAI took too long to answer.".into(),
        OpenAIError::Reqwest(_) => "OpenAI could not be reached.".into(),
        _ => "OpenAI's answer could not be read.".into(),
    }
}

fn explain_local(server: &Server, error: &OpenAIError) -> String {
    let name = server.kind.name();
    let no_key = || {
        let variable = server.kind.key_variable();
        format!("{name} wants a key. Set the {variable} environment variable and restart the app.")
    };
    let said = match error {
        OpenAIError::ApiError(e) if e.status_code.as_u16() == 401 => return no_key(),
        OpenAIError::ApiError(e) => e.api_error.message.clone(),
        // Not quite OpenAI's format: llama.cpp's codes are numbers, and
        // LM Studio may send `{"error": "text"}`.
        OpenAIError::JSONDeserialize(_, body) => {
            let body: Value = serde_json::from_str(body).unwrap_or_default();
            let error = &body["error"];
            if error["code"] == 401 {
                return no_key();
            }
            let said = error.as_str().or(error["message"].as_str());
            said.unwrap_or("something this app cannot read").to_string()
        }
        OpenAIError::Reqwest(e) if e.is_timeout() => {
            return format!("{name} took too long to answer.")
        }
        _ => {
            return format!(
                "{name} does not answer at {}. Is its server running?",
                server.url
            )
        }
    };
    let short: String = said.chars().take(300).collect();
    if said.to_lowercase().contains("context") {
        return format!(
            "The question does not fit the model's context. Load it in {name} with a longer one, \
             16384 or more. It said: {short}"
        );
    }
    format!("{name} answered: {short}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Conversation, ServerKind};
    use std::io::{Read as _, Write as _};

    const REPLY: &str = r#"{"answer":"Softer.","recommendations":[]}"#;

    fn run<T>(f: impl std::future::Future<Output = T>) -> T {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        runtime.enable_all().build().unwrap().block_on(f)
    }

    /// A server for one request: its address, and what it was sent.
    fn serve(status: u16, body: &str) -> (Server, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let answer = format!(
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{body}",
            body.len()
        );
        let sent = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut buffer = [0; 65536];
            loop {
                let n = stream.read(&mut buffer).unwrap();
                got.extend_from_slice(&buffer[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                let Some((head, sent)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let length = head.lines().find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    let is = name.eq_ignore_ascii_case("content-length");
                    is.then(|| value.trim().parse::<usize>().ok())?
                });
                if n == 0 || sent.len() >= length.unwrap_or(0) {
                    stream.write_all(answer.as_bytes()).unwrap();
                    return text;
                }
            }
        });
        (Server::new(ServerKind::LlamaCpp, &address).unwrap(), sent)
    }

    #[test]
    fn a_local_server_gets_the_talk_and_its_answer_is_read() {
        let mut talk = Conversation::default();
        let first = talk.question(None, Some("SETUP"), "One?");
        let reply = serde_json::from_str(REPLY).unwrap();
        talk.add(first, &reply);
        let body = json!({
            "choices": [{"finish_reason": "stop", "message":
                {"content": format!("<think>hm</think>\n{REPLY}"), "reasoning_content": "x"}}],
            "usage": {"prompt_tokens": 7, "completion_tokens": 3},
        });
        let (server, sent) = serve(200, &body.to_string());
        let question = talk.question(None, Some("SETUP"), "Two?");
        let answer = run(ask_local(&server, "m", &question)).unwrap();
        assert_eq!((answer.reply, answer.input_tokens), (reply, 7));

        let sent = sent.join().unwrap();
        assert!(sent.starts_with("POST /v1/chat/completions "), "{sent}");
        let sent: Value = serde_json::from_str(sent.split_once("\r\n\r\n").unwrap().1).unwrap();
        let roles = sent["messages"].as_array().unwrap().iter();
        let roles: Vec<_> = roles.map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "user"]);
        assert_eq!(sent["response_format"]["type"], "json_schema");
    }

    #[test]
    fn a_local_server_that_fails_is_explained() {
        let question = Conversation::default().question(None, None, "?");
        let fails = |status, body: &str| {
            let (server, sent) = serve(status, body);
            let error = run(ask_local(&server, "m", &question)).unwrap_err();
            sent.join().unwrap();
            error
        };
        let long = r#"{"error":{"message":"exceeds the available context size","code":400}}"#;
        assert!(fails(400, long).contains("longer one"));
        assert!(fails(400, r#"{"error":"No models loaded"}"#).contains("No models loaded"));
        assert!(fails(401, r#"{"error":{"message":"x","code":401}}"#).contains("LLAMA_API_KEY"));
        assert!(fails(200, r#"{"choices":[]}"#).contains("not complete"));

        let closed = Server::new(ServerKind::LmStudio, "127.0.0.1:1").unwrap();
        let error = run(models(&closed)).unwrap_err();
        assert!(error.contains("server running"), "{error}");
    }

    #[test]
    fn models_are_listed_without_the_ones_that_cannot_answer() {
        let body = r#"{"data":[{"id":"meta/muse-glimmer"},{"id":"text-embedding-bge"}]}"#;
        let (server, sent) = serve(200, body);
        assert_eq!(run(models(&server)).unwrap(), ["meta/muse-glimmer"]);
        assert!(sent.join().unwrap().starts_with("GET /v1/models "));
    }

    #[test]
    fn the_schema_is_strict() {
        fn check(value: &Value) {
            if value["type"] == "object" {
                assert_eq!(value["additionalProperties"], false);
                let keys = value["properties"].as_object().unwrap().len();
                assert_eq!(value["required"].as_array().unwrap().len(), keys);
            }
            assert!(value.get("$ref").is_none());
            if let Some(object) = value.as_object() {
                object.values().for_each(check);
            }
        }
        check(&local_schema());
        let pattern = local_schema().to_string().matches("pattern").count();
        assert_eq!(pattern, 1, "the value has moved in the schema");
        let schema = schema();
        check(&schema);
        assert!(schema.to_string().matches("additionalProperties").count() == 3);
    }

    #[test]
    fn openai_answers_are_read_past_the_thinking() {
        let done = json!({
            "status": "completed",
            "output": [
                {"type": "reasoning", "summary": []},
                {"type": "message", "content": [{"type": "output_text", "text": REPLY}]},
            ],
            "usage": {"input_tokens": 9, "output_tokens": 4},
        });
        let answer = read_openai(&done).unwrap();
        assert_eq!((answer.input_tokens, answer.output_tokens), (9, 4));

        let refused = json!({"status": "completed", "output": [
            {"type": "message", "content": [{"type": "refusal", "refusal": "No."}]},
        ]});
        assert!(read_openai(&refused).unwrap_err().contains("declined"));
        let cut = json!({"status": "incomplete",
            "incomplete_details": {"reason": "max_output_tokens"}});
        assert_eq!(read_openai(&cut).unwrap_err(), CUT_OFF);
        let failed = json!({"status": "failed", "error": {"message": "broken"}});
        assert!(read_openai(&failed).unwrap_err().contains("broken"));

        let question = Conversation::default().question(None, None, "?");
        let request = openai_request("gpt-6.3-astra", &question);
        assert_eq!(request["store"], false);
        assert_eq!(request["text"]["format"]["strict"], true);
    }
}

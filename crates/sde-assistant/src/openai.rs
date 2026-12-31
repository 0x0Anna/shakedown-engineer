//! Sending a question to OpenAI, or to another server that speaks its format.
//!
//! OpenAI has no Rust SDK of its own; `async-openai` is the one its docs
//! list. Requests are plain JSON, so that only the fields used here matter.
//! The other servers are called without it: it would hide the status of an
//! error that is not quite in OpenAI's format, and wait as long as a busy
//! server says before reporting it.

use std::time::Duration;

use async_openai::config::{OpenAIConfig, OPENAI_API_BASE};
use async_openai::error::OpenAIError;
use async_openai::Client;
use serde_json::{json, Value};

use crate::keys::{Key, KeySlot};
use crate::provider::{Server, ServerKind};
use crate::{prompt, Answer, Question, Reply};

/// Thinking included, so well above any answer.
const MAX_TOKENS: u32 = 16_000;
/// Room for the answer, a setup and some talk.
const MIN_CONTEXT: u64 = 32_768;
const TIMEOUT: Duration = Duration::from_secs(300);
const LIST_TIMEOUT: Duration = Duration::from_secs(10);
/// A local server may load the model first, and may run it on the processor.
const LOCAL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

const NO_KEY: &str = "OpenAI wants a key. Enter it above and press Save key.";
const BAD_SAVED_KEY: &str = "did not accept the saved key. Remove it above and enter another.";

type Api = Client<OpenAIConfig>;

pub async fn ask(model: &str, question: &Question) -> Result<Answer, String> {
    let key = KeySlot::openai().find().await?.ok_or(NO_KEY)?;
    // Not to where OPENAI_BASE_URL may point for another program.
    let config = OpenAIConfig::new()
        .with_api_base(OPENAI_API_BASE)
        .with_api_key(key.text);
    let api = client(config, reqwest::Client::builder().timeout(TIMEOUT))?;
    let responses = api.responses();
    let sent = responses.create_byot(openai_request(model, question));
    let response: Value = sent.await.map_err(|e| explain(&e, key.is_saved))?;
    read_openai(&response)
}

pub async fn ask_server(
    server: &Server,
    model: &str,
    question: &Question,
) -> Result<Answer, String> {
    if model.is_empty() {
        return Err(format!("Choose a model of {} first.", server.name()));
    }
    let key = match KeySlot::of(server).find().await {
        // It answers nobody without one, so the question need not go out.
        Ok(None) if server.kind == ServerKind::OpenRouter => return Err(key_problem(server, None)),
        Err(why) if server.kind == ServerKind::OpenRouter => return Err(why),
        // A custom one may want none, and says so if it does.
        found => found.ok().flatten(),
    };
    let key = key.as_ref();
    let timeout = if server.is_nearby() {
        LOCAL_TIMEOUT
    } else {
        TIMEOUT
    };
    let request = chat_request(server.kind, model, question);
    let response = call(server, key, "/chat/completions", Some(&request), timeout).await?;
    read_chat(server, key, &response)
}

/// The ids of the models a server can answer with. `use_key` is whether to
/// look for its key, which may ask the user to unlock the store.
pub async fn models(server: &Server, use_key: bool) -> Result<Vec<String>, String> {
    // OpenRouter shows its list to anyone.
    let key = if use_key && server.kind != ServerKind::OpenRouter {
        KeySlot::of(server).find().await?
    } else {
        None
    };
    let list = call(server, key.as_ref(), "/models", None, LIST_TIMEOUT).await?;
    let models = list["data"].as_array().into_iter().flatten();
    Ok(models
        .filter(|m| server.kind != ServerKind::OpenRouter || is_usable(m))
        .filter_map(|m| m["id"].as_str())
        // These turn text into numbers and cannot answer.
        .filter(|id| !id.to_lowercase().contains("embed"))
        .map(String::from)
        .collect())
}

/// Whether a model of OpenRouter takes everything in [`chat_request`], which
/// is refused otherwise, and has room for a setup next to the answer.
fn is_usable(model: &Value) -> bool {
    let supported = model["supported_parameters"].as_array();
    let takes = |name: &str| supported.is_some_and(|all| all.iter().any(|p| p == name));
    ["structured_outputs", "response_format", "max_tokens"]
        .into_iter()
        .all(takes)
        && model["context_length"].as_u64().unwrap_or(0) >= MIN_CONTEXT
}

fn client(config: OpenAIConfig, http: reqwest::ClientBuilder) -> Result<Api, String> {
    let http = http
        // A key should reach the address it was meant for and no other.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("The request could not be started: {e}"))?;
    Ok(Client::build(http, config))
}

/// Send `body` to a server, or get what is at `path` without one. Only the
/// server's own key goes with it, never OpenAI's.
async fn call(
    server: &Server,
    key: Option<&Key>,
    path: &str,
    body: Option<&Value>,
    timeout: Duration,
) -> Result<Value, String> {
    let mut http = reqwest::Client::builder()
        .timeout(timeout)
        // As above, a key should not be passed on.
        .redirect(reqwest::redirect::Policy::none());
    if server.is_nearby() {
        http = http.no_proxy();
    }
    let http = http
        .build()
        .map_err(|e| format!("The request could not be started: {e}"))?;
    let url = server.endpoint(path);
    let mut request = match body {
        Some(body) => http
            .post(url)
            .header("content-type", "application/json")
            .body(body.to_string()),
        None => http.get(url),
    };
    if let Some(key) = key {
        request = request.bearer_auth(&key.text);
    }
    let response = request.send().await.map_err(|e| unreachable(server, &e))?;
    let status = response.status();
    let text = response.text().await.map_err(|e| unreachable(server, &e))?;
    let body: Option<Value> = serde_json::from_str(&text).ok();
    if !status.is_success() {
        return Err(refused(
            server,
            key,
            status.as_u16(),
            &body.unwrap_or_default(),
        ));
    }
    body.ok_or_else(|| {
        format!(
            "The answer of {} could not be read. Is {} its address?",
            server.name(),
            server.url
        )
    })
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

fn chat_request(kind: ServerKind, model: &str, question: &Question) -> Value {
    let mut messages = vec![json!({"role": "system", "content": prompt::SYSTEM})];
    messages.extend(talk(question));
    // Services may refuse a schema with a pattern.
    let schema = if kind.is_local() {
        local_schema()
    } else {
        schema()
    };
    let mut request = json!({
        "model": model,
        "messages": messages,
        "response_format": {"type": "json_schema", "json_schema": {
            "name": "reply", "strict": true, "schema": schema,
        }},
        "stream": false,
    });
    // Some custom servers know this by another name, and some refuse it if it
    // leaves no room for the question. Without it their own limit applies.
    if kind != ServerKind::Custom {
        request["max_tokens"] = MAX_TOKENS.into();
    }
    if kind == ServerKind::OpenRouter {
        // Only hosts of the model that keep to the schema.
        request["provider"] = json!({"require_parameters": true});
    }
    request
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

fn read_chat(server: &Server, key: Option<&Key>, response: &Value) -> Result<Answer, String> {
    let choice = &response["choices"][0];
    // OpenRouter also reports errors in answers with status 200.
    for body in [response, choice] {
        if !body["error"].is_null() {
            return Err(refused(server, key, 200, body));
        }
    }
    match choice["finish_reason"].as_str() {
        Some("stop") => {}
        Some("length") if !server.kind.is_local() => return Err(CUT_OFF.into()),
        Some("length") => {
            return Err(format!(
                "{CUT_OFF} Loading the model with a longer context also helps."
            ))
        }
        Some("content_filter") => {
            return Err(format!("A filter of {} stopped the answer.", server.name()))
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

fn explain(error: &OpenAIError, is_saved_key: bool) -> String {
    match error {
        OpenAIError::ApiError(e) => {
            let code = e.api_error.code.as_deref();
            match e.status_code.as_u16() {
                401 if is_saved_key => format!("OpenAI {BAD_SAVED_KEY}"),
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

fn key_problem(server: &Server, key: Option<&Key>) -> String {
    let (name, variable) = (server.name(), server.kind.key_variable());
    match key {
        Some(key) if key.is_saved => format!("{name} {BAD_SAVED_KEY}"),
        Some(_) => format!("{name} did not accept the key in {variable}."),
        None if server.kind.is_local() => format!(
            "{name} wants a key. Set the {variable} environment variable and restart the app."
        ),
        None => format!("{name} wants a key. Enter it above and press Save key."),
    }
}

fn unreachable(server: &Server, error: &reqwest::Error) -> String {
    let name = server.name();
    if error.is_timeout() {
        return format!("{name} took too long to answer.");
    }
    if server.kind == ServerKind::OpenRouter {
        return "OpenRouter could not be reached.".into();
    }
    format!(
        "{name} does not answer at {}. Is its server running?",
        server.url
    )
}

/// What went wrong, for the user, by the HTTP status and the body.
fn refused(server: &Server, key: Option<&Key>, status: u16, body: &Value) -> String {
    let name = server.name();
    let error = &body["error"];
    let is = |code: u16| status == code || error["code"] == code;
    if is(401) {
        return key_problem(server, key);
    }
    // Not all keep to OpenAI's format: LM Studio may send `{"error": "text"}`.
    let said = said_in(error)
        .or(body["message"].as_str())
        .or(body["detail"].as_str())
        .map_or_else(|| format!("HTTP status {status}"), String::from);
    let short: String = said.chars().take(300).collect();
    if server.kind.is_local() && said.to_lowercase().contains("context") {
        return format!(
            "The question does not fit the model's context. Load it in {name} with a longer one, \
             16384 or more. It said: {short}"
        );
    }
    if is(429) {
        return format!(
            "{name} or this model is at its limit. Try again in a minute, or choose another \
             model. It said: {short}"
        );
    }
    format!("{name} answered: {short}")
}

/// What an error says. OpenRouter's own message for one of a model's host is
/// only that there was one; what the host said is next to it.
fn said_in(error: &Value) -> Option<&str> {
    let host = error["metadata"]["raw"].as_str().filter(|s| !s.is_empty());
    host.or(error["message"].as_str()).or(error.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Conversation;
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
        let answer = run(ask_server(&server, "m", &question)).unwrap();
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
            let error = run(ask_server(&server, "m", &question)).unwrap_err();
            sent.join().unwrap();
            error
        };
        let long = r#"{"error":{"message":"exceeds the available context size","code":400}}"#;
        assert!(fails(400, long).contains("longer one"));
        assert!(fails(400, r#"{"error":"No models loaded"}"#).contains("No models loaded"));
        assert!(fails(401, r#"{"error":{"message":"x","code":401}}"#).contains("LLAMA_API_KEY"));
        assert!(fails(200, r#"{"choices":[]}"#).contains("not complete"));

        let closed = Server::new(ServerKind::LmStudio, "127.0.0.1:1").unwrap();
        let error = run(models(&closed, true)).unwrap_err();
        assert!(error.contains("server running"), "{error}");
    }

    #[test]
    fn openrouter_is_asked_for_hosts_and_models_that_keep_to_the_schema() {
        let question = Conversation::default().question(None, None, "?");
        let request = chat_request(ServerKind::OpenRouter, "a/b", &question);
        assert_eq!(request["provider"]["require_parameters"], true);
        assert!(!request.to_string().contains("\"pattern\""));
        let request = chat_request(ServerKind::Custom, "a/b", &question);
        assert!(request.get("provider").is_none());

        assert!(request.get("max_tokens").is_none());

        let all = ["structured_outputs", "response_format", "max_tokens"];
        let body = json!({"data": [
            {"id": "a/b", "context_length": 131_072, "supported_parameters": all},
            {"id": "a/short", "context_length": 16_384, "supported_parameters": all},
            {"id": "a/no-limit", "context_length": 131_072, "supported_parameters": all[..2]},
        ]});
        let (mut server, sent) = serve(200, &body.to_string());
        server.kind = ServerKind::OpenRouter;
        assert_eq!(run(models(&server, false)).unwrap(), ["a/b"]);
        assert!(sent.join().unwrap().starts_with("GET /v1/models "));
    }

    #[test]
    fn a_custom_provider_answers_and_fails_under_its_host() {
        let question = Conversation::default().question(None, None, "?");
        let ask = |status, body: Value| {
            let (mut server, sent) = serve(status, &body.to_string());
            server.kind = ServerKind::Custom;
            let result = run(ask_server(&server, "m", &question));
            sent.join().unwrap();
            result
        };
        let done = json!({"choices": [{"finish_reason": "stop", "message": {"content": REPLY}}]});
        assert_eq!(ask(200, done).unwrap().reply.answer, "Softer.");
        let error = json!({"error": {"message": "No credits", "code": 402}});
        for status in [200, 402] {
            let said = ask(status, error.clone()).unwrap_err();
            assert_eq!(said, "127.0.0.1 answered: No credits");
        }
        let busy = json!({"error": {"message": "Provider returned error", "code": 429,
            "metadata": {"raw": "m is rate-limited upstream"}}});
        for status in [200, 429] {
            let said = ask(status, busy.clone()).unwrap_err();
            assert!(said.contains("another model") && said.ends_with("limited upstream"));
        }
        let locked = ask(401, json!({"detail": "Not authenticated"})).unwrap_err();
        assert!(locked.contains("wants a key"), "{locked}");
        let (mut server, _) = serve(200, "{}");
        server.kind = ServerKind::Custom;
        let refusal = |is_saved| {
            let text = String::from("secret");
            refused(&server, Some(&Key { text, is_saved }), 401, &Value::Null)
        };
        assert!(refusal(true).contains("the saved key"));
        assert!(refusal(false).contains("CUSTOM_API_KEY"));
        let odd = ask(422, json!({"detail": "No such model"})).unwrap_err();
        assert!(odd.ends_with("No such model"));
        assert!(ask(404, json!([]))
            .unwrap_err()
            .ends_with("HTTP status 404"));
        let cut = json!({"choices": [{"finish_reason": "length"}]});
        assert_eq!(ask(200, cut).unwrap_err(), CUT_OFF);
    }

    #[test]
    fn models_are_listed_without_the_ones_that_cannot_answer() {
        let body = r#"{"data":[{"id":"meta/muse-glimmer"},{"id":"text-embedding-bge"}]}"#;
        let (server, sent) = serve(200, body);
        assert_eq!(run(models(&server, false)).unwrap(), ["meta/muse-glimmer"]);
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

//! Development probe: stands in for the App on the link, for testing the daemon on a device
//! before the UI exists. Not part of the module.
//!
//! `link_probe <socket name> <package> <script.jsonl>`. Run it with the frontend package's uid
//! (`run-as`) while the App is stopped. Each script line is `{"operation", "payload"}` and is
//! sent after the previous one is answered; `"until_turn_end": true` also waits for that
//! session's `turn_end` record. A payload string `"$id"` is replaced by the last created
//! session id, `"$last:<JSON pointer>"` by that value of the last response's payload and
//! `"$step<N>:<JSON pointer>"` by that value of the Nth step's.
//! `"answer"` answers the turn's `ask_user` question. Every frame received except
//! streaming deltas is printed.

#[cfg(target_os = "android")]
fn main() {
    use serde_json::{Value, json};
    use std::io::{BufRead, Read, Write};
    use std::os::android::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};

    fn send(stream: &mut UnixStream, value: &Value) {
        let body = serde_json::to_vec(value).unwrap();
        stream
            .write_all(&(body.len() as u32).to_be_bytes())
            .unwrap();
        stream.write_all(&body).unwrap();
    }
    fn receive(stream: &mut UnixStream) -> Value {
        let mut header = [0_u8; 4];
        stream.read_exact(&mut header).unwrap();
        let mut body = vec![0_u8; u32::from_be_bytes(header) as usize];
        stream.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }
    fn substitute(value: &mut Value, id: &str, answers: &[Value]) {
        match value {
            Value::String(text) if text == "$id" => *text = id.to_owned(),
            Value::String(text) if text.starts_with('$') && text.contains(':') => {
                let (name, pointer) = text[1..].split_once(':').unwrap();
                let answer = match name {
                    "last" => answers.last(),
                    step => step
                        .strip_prefix("step")
                        .and_then(|number| number.parse::<usize>().ok())
                        .and_then(|number| answers.get(number.wrapping_sub(1))),
                };
                *value = answer
                    .and_then(|answer| answer.pointer(pointer))
                    .cloned()
                    .unwrap_or(Value::Null);
            }
            Value::Object(object) => object
                .values_mut()
                .for_each(|child| substitute(child, id, answers)),
            Value::Array(values) => values
                .iter_mut()
                .for_each(|child| substitute(child, id, answers)),
            _ => {}
        }
    }

    let arguments: Vec<String> = std::env::args().collect();
    let [_, socket, package, script] = arguments.as_slice() else {
        panic!("usage: link_probe <socket name> <package> <script.jsonl>");
    };
    let listener =
        UnixListener::bind_addr(&SocketAddr::from_abstract_name(socket).unwrap()).unwrap();
    // As the App does: a connection to the supervisor's wake socket starts a sleeping daemon.
    let _wake = UnixStream::connect_addr(
        &SocketAddr::from_abstract_name(format!("{socket}.wake")).unwrap(),
    );
    eprintln!("probe: waiting for the daemon on @{socket}");
    let (mut stream, _) = listener.accept().unwrap();
    let hello = receive(&mut stream);
    println!("<< {hello}");
    send(
        &mut stream,
        &json!({"protocol_version": 1, "role": "frontend", "package": package}),
    );
    let mut next_id = 0_u64;
    // The daemon answers the link before its Runtime has started.
    for _ in 0..300 {
        next_id += 1;
        send(
            &mut stream,
            &json!({"kind": "request", "id": next_id, "operation": "status", "payload": {}}),
        );
        let started = loop {
            let frame = receive(&mut stream);
            if frame["kind"] == "response" && frame["id"] == next_id {
                break frame["payload"]["started"] == true;
            }
        };
        if started {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let mut session = String::new();
    let mut answers = Vec::new();
    let lines = std::io::BufReader::new(std::fs::File::open(script).unwrap()).lines();
    for line in lines {
        let line = line.unwrap();
        if line.trim().is_empty() {
            continue;
        }
        let mut step: Value = serde_json::from_str(&line).unwrap();
        substitute(&mut step, &session, &answers);
        next_id += 1;
        let request = json!({"kind": "request", "id": next_id, "operation": step["operation"], "payload": step["payload"]});
        let mut shown = request.clone();
        for provider in shown
            .pointer_mut("/payload/providers")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if provider.get("api_key").is_some() {
                provider["api_key"] = json!("<redacted>");
            }
        }
        println!(">> {shown}");
        send(&mut stream, &request);
        let mut answered = false;
        let mut turn_ended = !step["until_turn_end"].as_bool().unwrap_or(false);
        while !(answered && turn_ended) {
            let frame = receive(&mut stream);
            // Streaming deltas repeat what the records hold.
            if frame["event"] == "delta" {
                continue;
            }
            // A question gets the step's "answer", sent like the App's answer.
            if frame["event"] == "record"
                && frame["payload"]["body"]["tool"] == "ask_user"
                && let Some(text) = step["answer"].as_str()
            {
                next_id += 1;
                send(
                    &mut stream,
                    &json!({"kind": "request", "id": next_id, "operation": "chat.answer", "payload": {"id": session, "text": text}}),
                );
                answered = false;
            }
            let shown = frame.to_string();
            println!(
                "<< {}",
                if shown.len() > 1500 && frame["kind"] != "response" {
                    format!(
                        "{}…",
                        &shown[..shown
                            .char_indices()
                            .nth(1500)
                            .map_or(shown.len(), |(index, _)| index)]
                    )
                } else {
                    shown
                }
            );
            if frame["kind"] == "response" && frame["id"] == next_id {
                answered = true;
                answers.push(frame["payload"].clone());
                if let Some(id) = frame["payload"]["id"].as_str() {
                    session = id.to_owned();
                }
            }
            if frame["kind"] == "event"
                && frame["event"] == "record"
                && frame["payload"]["body"]["kind"] == "turn_end"
            {
                turn_ended = true;
            }
        }
    }
}

#[cfg(not(target_os = "android"))]
fn main() {
    eprintln!("link_probe runs on Android only");
}

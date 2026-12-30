//! A tiny HTTP server for tests: answers each request with the next reply.

use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub struct Reply {
    status: u16,
    body: String,
    /// Pieces of a streamed answer instead of `body`.
    pieces: Option<Vec<String>>,
    /// The connection stays open after the last piece.
    hangs: bool,
}

impl Reply {
    pub fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.to_string(),
            pieces: None,
            hangs: false,
        }
    }

    /// A chat model that writes `words` one by one.
    pub fn words(words: &[&str]) -> Self {
        let mut reply = Self::unfinished(words);
        if let Some(pieces) = &mut reply.pieces {
            pieces.push("data: [DONE]\n\n".to_string());
        }
        reply
    }

    /// [`Self::words`] that breaks off after them.
    pub fn unfinished(words: &[&str]) -> Self {
        let event = |word: &&str| {
            let event = serde_json::json!({ "choices": [{ "delta": { "content": word } }] });
            format!("data: {event}\n\n")
        };
        Self {
            status: 200,
            body: String::new(),
            pieces: Some(words.iter().map(event).collect()),
            hangs: false,
        }
    }

    /// [`Self::words`] that never comes to an end.
    pub fn hanging(words: &[&str]) -> Self {
        Self {
            hangs: true,
            ..Self::unfinished(words)
        }
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    pub line: String,
    head: String,
    pub body: String,
}

impl Request {
    pub fn header(&self, name: &str) -> String {
        self.head
            .lines()
            .filter_map(|l| l.split_once(": "))
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.to_string())
            .unwrap_or_default()
    }
}

pub struct Server {
    pub url: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    pub async fn start(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        tokio::spawn(async move {
            for reply in replies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut data = Vec::new();
                let mut buffer = [0u8; 4096];
                let request = loop {
                    let n = socket.read(&mut buffer).await.unwrap();
                    data.extend_from_slice(&buffer[..n]);
                    let text = String::from_utf8_lossy(&data).to_string();
                    if let Some((head, _)) = text.split_once("\r\n\r\n") {
                        let line = head.lines().next().unwrap_or_default().to_string();
                        let mut request = Request {
                            line,
                            head: head.to_string(),
                            body: String::new(),
                        };
                        let length: usize = request.header("content-length").parse().unwrap_or(0);
                        let start = data.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                        if data.len() >= start + length || n == 0 {
                            request.body = String::from_utf8_lossy(&data[start..]).to_string();
                            break request;
                        }
                    }
                    assert!(n > 0, "the request was cut off");
                };
                seen.lock().unwrap().push(request);
                if let Some(pieces) = reply.pieces {
                    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
                    socket.write_all(head.as_bytes()).await.unwrap();
                    for piece in pieces {
                        socket.write_all(piece.as_bytes()).await.unwrap();
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                    if reply.hangs {
                        // Until the client gives up.
                        let _ = socket.read(&mut buffer).await;
                    }
                    let _ = socket.shutdown().await;
                    continue;
                }
                let answer = format!(
                    "HTTP/1.1 {} X\r\ncontent-type: application/json\r\nlocation: /elsewhere\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    reply.status,
                    reply.body.len(),
                    reply.body
                );
                socket.write_all(answer.as_bytes()).await.unwrap();
                let _ = socket.shutdown().await;
            }
        });
        Self { url, requests }
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
}

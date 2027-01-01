//! Chromium and the browsers made from it, through the protocol of their
//! developer tools: JSON over the little of WebSocket that it takes.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;

use serde_json::{Value, json};

use crate::error::Result;

use super::{TIMEOUT, unexpected};

pub(super) const ARGUMENTS: &[&str] = &[
    "--headless=new",
    "--remote-debugging-port=0",
    "--no-first-run",
    "--no-default-browser-check",
    "--mute-audio",
    "--password-store=basic",
    "--blink-settings=imagesEnabled=false",
    // The program that starts must be the one that goes on.
    #[cfg(windows)]
    "--do-not-de-elevate",
];

const MAX_ANSWER: u64 = 16 * 1024 * 1024;

const TEXT: u8 = 1;
const CONTINUES: u8 = 0;
const CLOSE: u8 = 8;

pub(super) struct DevTools {
    stream: BufReader<TcpStream>,
    last: u64,
    /// The page, once it is open.
    session: Option<String>,
}

impl DevTools {
    pub(super) fn connect(port: u16, path: &str) -> Result<Self> {
        let stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let mut stream = BufReader::new(stream);
        // The key proves that the other end knows WebSocket, and it does.
        let request = format!(
            "GET {} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: bXVzaWNhaC1tdXNpY2FoIQ==\r\n\r\n",
            path.trim()
        );
        stream.get_mut().write_all(request.as_bytes())?;
        let mut line = String::new();
        stream.read_line(&mut line)?;
        if !line.contains(" 101 ") {
            return Err(unexpected(line.trim()));
        }
        while !line.trim().is_empty() {
            line.clear();
            stream.read_line(&mut line)?;
        }
        Ok(Self {
            stream,
            last: 0,
            session: None,
        })
    }

    /// Uses the page that the browser opened by itself: some have trouble with new
    /// ones without a window.
    pub(super) fn open(&mut self, url: &str, width: u32, height: u32) -> Result<()> {
        let targets = self.ask("Target.getTargets", &json!({}))?;
        let targets = targets["targetInfos"].as_array();
        let page = targets
            .into_iter()
            .flatten()
            .find(|target| target["type"] == "page")
            .ok_or_else(|| unexpected("no page"))?;
        let page = json!({"targetId": page["targetId"], "flatten": true});
        let session = self.ask("Target.attachToTarget", &page)?;
        self.session = session["sessionId"].as_str().map(str::to_owned);
        // In this order: Vivaldi stops answering with an empty page so tall.
        self.ask("Page.navigate", &json!({ "url": url }))?;
        let size = json!({
            "width": width, "height": height, "deviceScaleFactor": 1, "mobile": false
        });
        self.ask("Emulation.setDeviceMetricsOverride", &size)?;
        Ok(())
    }

    pub(super) fn eval(&mut self, expression: &str) -> Result<Value> {
        let script = json!({"expression": expression, "returnByValue": true});
        let mut answer = self.ask("Runtime.evaluate", &script)?;
        if let Some(exception) = answer.get("exceptionDetails") {
            return Err(unexpected(&exception["text"].to_string()));
        }
        Ok(answer["result"]["value"].take())
    }

    pub(super) fn quit(&mut self) {
        self.session = None;
        let _ = self.ask("Browser.close", &json!({}));
    }

    fn ask(&mut self, method: &str, parameters: &Value) -> Result<Value> {
        self.last += 1;
        let mut message = json!({"id": self.last, "method": method, "params": parameters});
        if let Some(session) = &self.session {
            message["sessionId"] = session.as_str().into();
        }
        let frame = text_frame(&message.to_string());
        self.stream.get_mut().write_all(&frame)?;
        // What the browser says by itself comes in between.
        loop {
            let mut answer = read_message(&mut self.stream)?;
            if answer["id"].as_u64() != Some(self.last) {
                continue;
            }
            return match answer.get("error") {
                Some(error) => Err(unexpected(error["message"].as_str().unwrap_or(method))),
                None => Ok(answer["result"].take()),
            };
        }
    }
}

/// Who connects must mask its frames. A mask of zeros leaves them as they are.
fn text_frame(text: &str) -> Vec<u8> {
    const LAST: u8 = 0x80;
    const MASKED: u8 = 0x80;
    let mut frame = vec![LAST | TEXT];
    match text.len() {
        len @ 0..=125 => frame.push(MASKED | len as u8),
        len @ 126..=0xffff => {
            frame.push(MASKED | 126);
            frame.extend((len as u16).to_be_bytes());
        }
        len => {
            frame.push(MASKED | 127);
            frame.extend((len as u64).to_be_bytes());
        }
    }
    frame.extend([0; 4]);
    frame.extend(text.as_bytes());
    frame
}

/// The next message, which may come in several frames.
fn read_message(stream: &mut impl Read) -> Result<Value> {
    let mut message = Vec::new();
    loop {
        let mut head = [0; 2];
        stream.read_exact(&mut head)?;
        let len = match head[1] & 0x7f {
            126 => {
                let mut len = [0; 2];
                stream.read_exact(&mut len)?;
                u64::from(u16::from_be_bytes(len))
            }
            127 => {
                let mut len = [0; 8];
                stream.read_exact(&mut len)?;
                u64::from_be_bytes(len)
            }
            len => u64::from(len),
        };
        if len > MAX_ANSWER || message.len() as u64 > MAX_ANSWER {
            return Err(unexpected("too long"));
        }
        let mut body = vec![0; len as usize];
        stream.read_exact(&mut body)?;
        match head[0] & 0x0f {
            TEXT | CONTINUES => message.extend(body),
            CLOSE => return Err(unexpected("closed")),
            // Pings, not worth an answer in so short a time.
            _ => continue,
        }
        if head[0] & 0x80 != 0 {
            return serde_json::from_slice(&message).map_err(|err| unexpected(&err.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_written_and_read_at_every_length() {
        for len in [5, 200, 70_000] {
            let text = json!({"a": "x".repeat(len)}).to_string();
            let mut frame = text_frame(&text);
            // As the browser sends it: without the mask.
            frame[1] &= 0x7f;
            let mask = frame.len() - text.len() - 4;
            frame.drain(mask..mask + 4);
            let message = read_message(&mut frame.as_slice()).unwrap();
            assert_eq!(message["a"].as_str().map(str::len), Some(len));
        }
    }

    #[test]
    fn a_message_may_come_in_pieces() {
        let pieces = b"\x01\x04{\"a\"\x89\x00\x80\x03:1}";
        assert_eq!(
            read_message(&mut pieces.as_slice()).unwrap(),
            json!({"a": 1})
        );
        assert!(read_message(&mut b"\x88\x00".as_slice()).is_err());
        assert!(read_message(&mut b"\x81\x7f\xff\xff\xff\xff\xff\xff\xff\xff".as_slice()).is_err());
    }
}

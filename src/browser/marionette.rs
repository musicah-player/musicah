//! Firefox, through its own protocol for automation: JSON over TCP, each message
//! after its length.

use std::io::{BufReader, Read, Write};
use std::net::TcpStream;

use serde_json::{Value, json};

use crate::error::Result;

use super::{TIMEOUT, unexpected};

/// A free port, no sound and no images. Smaller pixels make room for a window
/// taller than the 16384 of the real ones.
pub(super) const SETTINGS: &str = r#"
user_pref("marionette.port", 0);
user_pref("media.volume_scale", "0.0");
user_pref("permissions.default.image", 2);
user_pref("layout.css.devPixelsPerPx", "0.25");
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("app.update.enabled", false);
"#;

pub(super) const ARGUMENTS: &[&str] = &[
    "--headless",
    "--no-remote",
    "--marionette",
    // The program that starts must be the one that goes on.
    #[cfg(windows)]
    "--wait-for-browser",
    #[cfg(windows)]
    "--no-deelevate",
];

/// Far above any answer we ask for.
const MAX_ANSWER: usize = 16 * 1024 * 1024;

pub(super) struct Marionette {
    stream: BufReader<TcpStream>,
    last: u64,
}

impl Marionette {
    pub(super) fn connect(port: u16) -> Result<Self> {
        let stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let mut firefox = Self {
            stream: BufReader::new(stream),
            last: 0,
        };
        // It introduces itself first.
        firefox.read()?;
        // Navigation does not wait for the images and the like.
        let quick = json!({"capabilities": {"alwaysMatch": {"pageLoadStrategy": "eager"}}});
        firefox.ask("WebDriver:NewSession", &quick)?;
        Ok(firefox)
    }

    pub(super) fn open(&mut self, url: &str, width: u32, height: u32) -> Result<()> {
        let size = json!({"width": width, "height": height});
        self.ask("WebDriver:SetWindowRect", &size)?;
        self.ask("WebDriver:Navigate", &json!({ "url": url }))?;
        Ok(())
    }

    pub(super) fn eval(&mut self, expression: &str) -> Result<Value> {
        let script = json!({"script": format!("return {expression}"), "args": []});
        let mut answer = self.ask("WebDriver:ExecuteScript", &script)?;
        Ok(answer["value"].take())
    }

    pub(super) fn quit(&mut self) {
        let _ = self.ask("Marionette:Quit", &json!({"flags": ["eForceQuit"]}));
    }

    fn ask(&mut self, command: &str, parameters: &Value) -> Result<Value> {
        self.last += 1;
        let message = json!([0, self.last, command, parameters]).to_string();
        let message = format!("{}:{message}", message.len());
        self.stream.get_mut().write_all(message.as_bytes())?;
        let mut answer = self.read()?;
        match &answer[2] {
            Value::Null => Ok(answer[3].take()),
            error => Err(unexpected(error["message"].as_str().unwrap_or(command))),
        }
    }

    fn read(&mut self) -> Result<Value> {
        let mut len = 0usize;
        loop {
            let mut byte = [0];
            self.stream.read_exact(&mut byte)?;
            match byte[0] {
                b':' => break,
                digit @ b'0'..=b'9' if len <= MAX_ANSWER => {
                    len = len * 10 + usize::from(digit - b'0');
                }
                _ => return Err(unexpected("not a length")),
            }
        }
        if len > MAX_ANSWER {
            return Err(unexpected("too long"));
        }
        let mut body = vec![0; len];
        self.stream.read_exact(&mut body)?;
        serde_json::from_slice(&body).map_err(|err| unexpected(&err.to_string()))
    }
}

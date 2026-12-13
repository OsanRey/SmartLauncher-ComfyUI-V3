use crate::{err, progress::CommandProgress};
use launcher_contracts::{ConsoleLine, Context, Event, Result};
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};
use tokio::io::{AsyncRead, AsyncReadExt};

const MAX_LINE_BYTES: usize = 8192;
static NEXT_LINE: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
enum Escape {
    #[default]
    Text,
    Start,
    Intermediate,
    Csi,
    String,
    StringEscape,
}
#[derive(Default)]
struct Decoder {
    escape: Escape,
    bytes: Vec<u8>,
    truncated: bool,
    after_cr: bool,
}
impl Decoder {
    // CSI/OSC/DCS and single escapes are consumed even across read boundaries.
    fn push(&mut self, byte: u8) -> Option<(Option<String>, bool)> {
        use Escape::*;
        self.escape = match self.escape {
            Start => match byte {
                b'[' => Csi,
                b']' | b'P' | b'X' | b'^' | b'_' => String,
                0x20..=0x2f => Intermediate,
                0x1b => Start,
                _ => Text,
            },
            Intermediate => {
                if (0x30..=0x7e).contains(&byte) {
                    Text
                } else {
                    Intermediate
                }
            }
            Csi => {
                if (0x40..=0x7e).contains(&byte) {
                    Text
                } else if byte == 0x1b {
                    Start
                } else {
                    Csi
                }
            }
            String => match byte {
                7 => Text,
                0x1b => StringEscape,
                _ => String,
            },
            StringEscape => match byte {
                b'\\' | 7 => Text,
                0x1b => StringEscape,
                _ => String,
            },
            Text => match byte {
                0x1b => Start,
                b'\r' | b'\n' => {
                    let cr = byte == b'\r';
                    let commit_only = !cr && self.after_cr && self.bytes.is_empty();
                    self.after_cr = cr;
                    return Some(((!commit_only).then(|| self.take()), cr));
                }
                8 => {
                    if let Some(last) = self.bytes.pop() {
                        let mut byte = last;
                        while byte & 0xc0 == 0x80 {
                            let Some(previous) = self.bytes.pop() else {
                                break;
                            };
                            byte = previous;
                        }
                    }
                    Text
                }
                b'\t' | 0x20..=0x7e | 0x80..=0xff => {
                    if self.bytes.len() < MAX_LINE_BYTES {
                        self.bytes.push(byte)
                    } else {
                        self.truncated = true
                    }
                    Text
                }
                _ => Text,
            },
        };
        None
    }
    fn take(&mut self) -> String {
        let mut line = String::from_utf8_lossy(&self.bytes).into_owned();
        if self.truncated {
            line.push('…');
        }
        self.bytes.clear();
        self.truncated = false;
        line
    }
}
#[derive(Default)]
struct Stream {
    replace_id: Option<u64>,
    pip_tick: bool,
    latest: String,
    tail: String,
}
impl Stream {
    fn record(
        &mut self,
        text: Option<String>,
        cr: bool,
        ctx: &Context,
        progress: Option<&Mutex<CommandProgress>>,
    ) {
        let Some(text) = text else {
            self.commit();
            return;
        };
        if cr && text.is_empty() {
            return;
        }
        let mut pip_tick = false;
        let mut visible = true;
        if let Some(observer) = progress {
            let mut observer = observer.lock().unwrap();
            observer.observe(&text, ctx);
            visible = !matches!(*observer, CommandProgress::Probe);
            pip_tick = observer.replaces_line(&text);
        }
        let replacing = cr || pip_tick;
        if self.pip_tick && !pip_tick {
            self.commit();
        }
        if replacing {
            self.replace_id
                .get_or_insert_with(|| NEXT_LINE.fetch_add(1, Ordering::Relaxed));
        }
        if visible {
            (ctx.output)(Event::Console(ConsoleLine {
                text: crate::redact(&text),
                replace_id: self.replace_id,
            }));
        }
        self.latest = text;
        self.pip_tick = pip_tick;
        if !replacing {
            self.commit();
        }
    }
    fn commit(&mut self) {
        self.tail.push_str(&self.latest);
        self.tail.push('\n');
        self.latest.clear();
        self.replace_id = None;
        self.pip_tick = false;
        if self.tail.len() > 65536 {
            let cut = self.tail.ceil_char_boundary(self.tail.len() - 32768);
            self.tail.drain(..cut);
        }
    }
}
pub async fn drain(
    mut pipe: impl AsyncRead + Unpin,
    ctx: Context,
    progress: Option<&Mutex<CommandProgress>>,
) -> Result<String> {
    let mut buffer = [0; 8192];
    let mut decoder = Decoder::default();
    let mut stream = Stream::default();
    loop {
        let n = pipe.read(&mut buffer).await.map_err(err)?;
        if n == 0 {
            break;
        }
        for &byte in &buffer[..n] {
            if let Some((line, cr)) = decoder.push(byte) {
                stream.record(line, cr, &ctx, progress);
            }
        }
    }
    if !decoder.bytes.is_empty() {
        stream.record(Some(decoder.take()), false, &ctx, progress);
    } else if stream.replace_id.is_some() {
        stream.commit();
    }
    Ok(stream.tail.trim().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[tokio::test]
    async fn normalizes_crlf_ansi_and_updates_independently_per_pipe() {
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let lines = Arc::new(Mutex::new(Vec::new()));
        let events = lines.clone();
        let ctx = Context {
            cancel,
            output: Arc::new(move |event| {
                if let Event::Console(line) = event {
                    events.lock().unwrap().push(line)
                }
            }),
        };
        let got=drain("\u{1b}[32m10%\r\u{1b}[2K50%\r100%\r\n\u{1b}]8;;https://fixture\u{1b}\\Внимание\u{1b}]8;;\u{7}\nnext".as_bytes(),ctx.clone(),None).await.unwrap();
        assert_eq!(got, "100%\nВнимание\nnext");
        let pip = Mutex::new(CommandProgress::pip("fixture".into()));
        drain(
            b"Progress 0 of 100\nProgress 100 of 100\nInstalling collected packages: test\n"
                .as_slice(),
            ctx,
            Some(&pip),
        )
        .await
        .unwrap();
        let lines = lines.lock().unwrap();
        assert_eq!(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            [
                "10%",
                "50%",
                "100%",
                "Внимание",
                "next",
                "Progress 0 of 100",
                "Progress 100 of 100",
                "Installing collected packages: test"
            ]
        );
        assert!(lines[0].replace_id.is_some() && lines[0].replace_id == lines[2].replace_id);
        assert!(
            lines[5].replace_id.is_some()
                && lines[5].replace_id == lines[6].replace_id
                && lines[0].replace_id != lines[5].replace_id
        );
    }
    #[tokio::test]
    async fn limits_long_unterminated_records() {
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let ctx = Context {
            cancel,
            output: Arc::new(|_| {}),
        };
        let mut input = vec![b'a'; MAX_LINE_BYTES * 4];
        input.extend_from_slice(b"\nError: preserved\n");
        let out = drain(input.as_slice(), ctx, None).await.unwrap();
        assert!(out.len() < MAX_LINE_BYTES + 32);
        assert!(out.ends_with("…\nError: preserved"));
    }
}

/*

    WARNING
    The code below is PURE BULLSHIT. Have you ever seen shit on the sidewalk? This would be an entire sewer canal system.
    YOU HAVE BEEN WARNED!
    -d

*/
use super::api::{self, Change};
use crate::library::helpers::{date, model};
use crate::library::images;
use crate::{ChangeKind, MainWindow, ModChange, ModChangeLine, TextBlock, TextKind};
use log::*;
use slint::{ComponentHandle, Image, Model, ModelRc, StyledText};

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Block {
    pub kind: TextKind,
    pub level: i32,
    pub marker: String,
    pub text: String,
}

pub fn changes(changes: &[Change]) -> ModelRc<ModChange> {
    let changes = changes.iter().map(|change| {
        let version = if change.version.is_empty() {
            &change.title
        } else {
            &change.version
        };
        let lines = change.entries.iter().map(|(label, text)| ModChangeLine {
            kind: match label.as_str() {
                "Addition" | "Feature" => ChangeKind::Added,
                "Bugfix" => ChangeKind::Fixed,
                "Improvement" | "Optimization" => ChangeKind::Improved,
                "Removal" => ChangeKind::Removed,
                "Overhaul" | "Refactor" => ChangeKind::Overhaul,
                _ => ChangeKind::Adjustment,
            },
            label: label.into(),
            text: text.into(),
        });
        ModChange {
            version: version.into(),
            date: date(change.added),
            text: blocks(&change.text),
            lines: model(lines.collect()),
        }
    });
    model(changes.collect())
}

pub fn blocks(blocks: &[Block]) -> ModelRc<TextBlock> {
    let blocks = blocks.iter().map(|block| TextBlock {
        kind: block.kind,
        level: block.level,
        marker: block.marker.as_str().into(),
        text: match block.kind {
            TextKind::Code => StyledText::from_plain_text(&block.text),
            TextKind::Rule | TextKind::Picture => StyledText::default(),
            _ => StyledText::from_markdown(&block.text).unwrap_or_else(|e| {
                warn!("could not format a description: {e}");
                StyledText::from_plain_text(&block.text)
            }),
        },
        url: block.text.as_str().into(),
        picture: Image::default(),
    });
    model(blocks.collect())
}

pub fn load_pictures(
    w: &MainWindow,
    blocks: &ModelRc<TextBlock>,
    current: fn(&MainWindow) -> ModelRc<TextBlock>,
) {
    let (rows, urls): (Vec<usize>, Vec<String>) = blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| block.kind == TextKind::Picture)
        .map(|(row, block)| (row, block.url.into()))
        .unzip();
    if urls.is_empty() {
        return;
    }
    let (scale, weak) = (w.window().scale_factor(), w.as_weak());
    std::thread::spawn(move || {
        api::pictures(&urls, |index, picture| {
            let Some(picture) = picture else {
                return;
            };
            let picture = images::fit(&picture, 860.0, 484.0, scale);
            let (row, url) = (rows[index], urls[index].clone());
            let _ = weak.upgrade_in_event_loop(move |w| {
                let blocks = current(&w);
                if let Some(mut block) = blocks.row_data(row).filter(|block| block.url == url) {
                    block.picture = Image::from_rgba8(picture);
                    blocks.set_row_data(row, block);
                }
            });
        });
    });
}

fn entities(html: &str) -> String {
    let mut out = html.to_string();
    for (entity, character) in [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&#039;", "'"),
        ("&amp;", "&"),
    ] {
        out = out.replace(entity, character);
    }
    out
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let (_, value) = tag.split_once(&format!("{name}=\""))?;
    value.split('"').next()
}

pub(super) fn rich(html: &str, pictures: bool) -> Vec<Block> {
    fn finish(blocks: &mut Vec<Block>, current: &mut Block, next: Block) {
        let mut done = std::mem::replace(current, next);
        done.text.truncate(done.text.trim_end().len());
        if !done.text.is_empty() {
            blocks.push(done);
        }
    }

    let mut blocks = Vec::new();
    let mut current = Block::default();
    let mut styles: Vec<&str> = Vec::new();
    let mut lists: Vec<Option<u32>> = Vec::new();
    let mut link = None;
    let mut quoted = false;

    for (index, part) in html.split('<').enumerate() {
        let (tag, words) = match part.split_once('>') {
            _ if index == 0 => ("", part),
            Some(found) => found,
            None => continue,
        };
        let name = tag
            .split([' ', '\n'])
            .next()
            .unwrap_or_default()
            .to_lowercase();
        let (open, name) = match name.strip_prefix('/') {
            Some(name) => (false, name),
            None => (true, name.trim_end_matches('/')),
        };
        match name {
            "ul" | "ol" if open => lists.push((name == "ol").then_some(0)),
            "ul" | "ol" => {
                lists.pop();
            }
            "blockquote" => quoted = open,
            _ => {}
        }
        let base = Block {
            kind: match (lists.is_empty(), quoted) {
                (_, true) => TextKind::Quote,
                (false, _) => TextKind::Item,
                _ => TextKind::Text,
            },
            level: lists.len() as i32,
            ..Default::default()
        };
        let style = match name {
            "b" | "strong" => "**",
            "i" | "em" => "*",
            "s" | "del" | "strike" => "~~",
            "u" | "ins" => "<u>",
            "code" if current.kind != TextKind::Code => "`",
            _ => "",
        };
        match name {
            _ if !style.is_empty() => {
                if open {
                    styles.push(style);
                } else if let Some(last) = styles.iter().rposition(|open| *open == style) {
                    styles.remove(last);
                }
            }
            "a" => {
                link = attribute(tag, "href")
                    .filter(|url| open && url.starts_with("http"))
                    .map(entities);
            }
            "br" if current.kind != TextKind::Code && current.text.ends_with('\n') => {
                finish(&mut blocks, &mut current, base);
            }
            "br" if !current.text.is_empty() => {
                current
                    .text
                    .truncate(current.text.trim_end_matches(' ').len());
                current.text.push('\n');
            }
            "p" | "div" | "tr" if !current.text.is_empty() && current.kind != TextKind::Code => {
                finish(&mut blocks, &mut current, base);
            }
            "li" if open => {
                let marker = match lists.last_mut() {
                    Some(Some(number)) => {
                        *number += 1;
                        format!("{number}.")
                    }
                    _ => "•".into(),
                };
                let next = Block {
                    kind: TextKind::Item,
                    level: base.level.max(1),
                    marker,
                    ..base
                };
                finish(&mut blocks, &mut current, next);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if open => {
                let next = Block {
                    kind: TextKind::Heading,
                    level: i32::from(name.as_bytes()[1] - b'0'),
                    ..base
                };
                finish(&mut blocks, &mut current, next);
            }
            "pre" if open => {
                let next = Block {
                    kind: TextKind::Code,
                    ..Default::default()
                };
                finish(&mut blocks, &mut current, next);
            }
            "ul" | "ol" | "blockquote" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "pre" => {
                finish(&mut blocks, &mut current, base);
            }
            "hr" => {
                finish(&mut blocks, &mut current, base);
                blocks.push(Block {
                    kind: TextKind::Rule,
                    ..Default::default()
                });
            }
            "img" | "iframe" if open => {
                let url = entities(attribute(tag, "src").unwrap_or_default());
                if pictures && url.starts_with("https://images.gamebanana.com/") {
                    finish(&mut blocks, &mut current, base);
                    blocks.push(Block {
                        kind: TextKind::Picture,
                        text: url,
                        ..Default::default()
                    });
                } else if url.starts_with("http") {
                    write(&mut current.text, &url, &styles, None);
                    current.text.push(' ');
                }
            }
            _ => {}
        }

        let words = entities(words);
        if current.kind == TextKind::Code {
            current.text += &words;
        } else if current.kind == TextKind::Heading && !styles.contains(&"**") {
            write(
                &mut current.text,
                &words,
                &[&["**"], styles.as_slice()].concat(),
                link.as_deref(),
            );
        } else {
            write(&mut current.text, &words, &styles, link.as_deref());
        }
    }
    finish(&mut blocks, &mut current, Block::default());
    blocks
}

fn write(out: &mut String, text: &str, styles: &[&str], link: Option<&str>) {
    let edge = |c: Option<char>| c.is_some_and(|c| !c.is_alphanumeric() && !c.is_whitespace());
    let run = |out: &mut String, text: &str, link: Option<&str>| {
        if text.is_empty() {
            return;
        }
        let mut run = String::new();
        if styles.contains(&"`") {
            run = format!("`{}`", text.replace('`', "'"));
        } else {
            for c in text.chars().filter(|c| *c != '\u{e541}') {
                if c.is_ascii_punctuation() {
                    run.push('\\');
                }
                run.push(c);
            }
        }
        if let Some(url) = link {
            let url = url
                .replace(' ', "%20")
                .replace('<', "%3C")
                .replace('>', "%3E");
            run = format!("[{run}](<{}>)", url.replace('\\', "%5C"));
        }
        for style in styles.iter().rev().filter(|style| **style != "`") {
            run = match *style {
                "<u>" => format!("<u>{run}</u>"),
                style => format!("{style}{run}{style}"),
            };
        }
        if run.starts_with('`') && out.ends_with('`') && !out.ends_with("\\`") {
            out.pop();
            run.remove(0);
        }
        let styled = run.starts_with(['*', '~']);
        let content = |text: &str| !text.ends_with("\\*") && !text.ends_with("\\~");
        let closed = out.ends_with(['*', '~']) && content(out);
        let before = out.trim_end_matches(['*', '~']).chars().last();
        let after = run.trim_start_matches(['*', '~']).chars().next();
        if (closed && (styled || edge(before)))
            || (styled && edge(after) && !out.is_empty() && !out.ends_with(char::is_whitespace))
        {
            out.push('\u{200a}');
        }
        *out += &run;
    };
    let space = |out: &mut String| {
        if !out.is_empty() && !out.ends_with([' ', '\n']) {
            out.push(' ');
        }
    };

    if text.starts_with(char::is_whitespace) {
        space(out);
    }
    let mut plain = Vec::new();
    for word in text.split_whitespace() {
        if link.is_none() && (word.starts_with("https://") || word.starts_with("http://")) {
            if !plain.is_empty() {
                run(out, &plain.join(" "), None);
                space(out);
                plain.clear();
            }
            run(
                out,
                word,
                Some(word.trim_end_matches([')', '.', ',', ';', ':'])),
            );
            out.push(' ');
        } else {
            plain.push(word);
        }
    }
    run(out, &plain.join(" "), link);
    if plain.is_empty()
        && !text.ends_with(char::is_whitespace)
        && out.ends_with(' ')
        && !text.is_empty()
    {
        out.pop();
    }
    if text.ends_with(char::is_whitespace) {
        space(out);
    }
}

pub(super) fn plain(html: &str) -> String {
    let mut parts = html.split('<');
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let Some((tag, text)) = part.split_once('>') else {
            continue;
        };
        let tag = tag.to_lowercase();
        out += match tag.split([' ', '/']).find(|part| !part.is_empty()) {
            Some("li") if !tag.starts_with('/') => "\n• ",
            Some(
                "br" | "hr" | "tr" | "p" | "div" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5"
                | "h6",
            ) => "\n",
            _ => "",
        };
        out += text;
    }
    out = entities(&out);

    let mut lines: Vec<&str> = Vec::new();
    for line in out.lines().map(str::trim) {
        if !line.is_empty() || lines.last().is_some_and(|last| !last.is_empty()) {
            lines.push(line);
        }
    }
    lines.join("\n").trim().to_string()
}

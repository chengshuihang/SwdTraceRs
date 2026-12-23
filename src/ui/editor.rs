use super::*;
use crate::image::{self, Instruction};
use std::{
    collections::BTreeMap,
    sync::mpsc::{self, Receiver},
};

struct Row {
    line: u64,
    address: Option<u64>,
    asm: bool,
    text: String,
    spans: Vec<Span>,
    // Skeleton line (brace / `else` / signature) inside a block that has machine code;
    // keeps highlighting even when it has no own instruction address.
    structural: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenKind {
    Plain,
    Keyword,
    Type,
    String,
    Number,
    Comment,
    Preproc,
    Call,
}

#[derive(Clone, Debug)]
struct Span {
    start: usize,
    end: usize,
    kind: TokenKind,
}


const KEYWORDS: &[&str] = &[
    "auto", "break", "case", "const", "continue", "default", "do", "else", "enum", "extern",
    "for", "goto", "if", "inline", "register", "restrict", "return", "sizeof", "static",
    "struct", "switch", "typedef", "union", "volatile", "while", "asm", "__asm__",
    "__attribute__", "__inline", "__weak", "__packed", "__IO", "__I", "__O", "true",
    "false", "NULL",
];

const TYPES: &[&str] = &[
    "void", "char", "short", "int", "long", "float", "double", "signed", "unsigned", "bool",
    "_Bool", "size_t", "ssize_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "int8_t",
    "int16_t", "int32_t", "int64_t", "uintptr_t", "intptr_t", "u8", "u16", "u32", "u64",
    "i8", "i16", "i32", "i64", "usize", "isize", "f32", "f64",
];

fn push_span(spans: &mut Vec<Span>, start: usize, end: usize, kind: TokenKind) {
    if start >= end {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.kind == kind && last.end == start {
            last.end = end;
            return;
        }
    }
    spans.push(Span { start, end, kind });
}

// Lightweight C/C++ tokenizer. Painted on lines with an instruction address or
// structural skeleton lines; other unmapped lines stay muted.
fn highlight_line(text: &str, in_block: &mut bool) -> Vec<Span> {
    let mut spans = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let trimmed_start = len - text.trim_start().len();
    let ident_start = |b: u8| b.is_ascii_alphabetic() || b == b'_';
    let ident_cont = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    while i < len {
        if *in_block {
            if let Some(pos) = text[i..].find("*/") {
                let end = i + pos + 2;
                push_span(&mut spans, i, end, TokenKind::Comment);
                i = end;
                *in_block = false;
            } else {
                push_span(&mut spans, i, len, TokenKind::Comment);
                i = len;
            }
            continue;
        }
        let b = bytes[i];
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            push_span(&mut spans, i, len, TokenKind::Comment);
            break;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            *in_block = true;
            if let Some(pos) = text[i + 2..].find("*/") {
                let end = i + 2 + pos + 2;
                push_span(&mut spans, i, end, TokenKind::Comment);
                i = end;
                *in_block = false;
            } else {
                push_span(&mut spans, i, len, TokenKind::Comment);
                i = len;
            }
            continue;
        }
        if i == trimmed_start && b == b'#' {
            push_span(&mut spans, i, len, TokenKind::Preproc);
            break;
        }
        if b == b'"' || b == b'\'' {
            let quote = b;
            let mut j = i + 1;
            while j < len {
                let c = bytes[j];
                if c == b'\\' {
                    j += 2;
                    continue;
                }
                j += 1;
                if c == quote {
                    break;
                }
            }
            let end = j.min(len);
            push_span(&mut spans, i, end, TokenKind::String);
            i = end;
            continue;
        }
        if b.is_ascii_digit() {
            let mut j = i + 1;
            while j < len {
                let c = bytes[j];
                if c.is_ascii_alphanumeric() || c == b'_' || c == b'.' || c == b'\'' {
                    j += 1;
                } else {
                    break;
                }
            }
            push_span(&mut spans, i, j, TokenKind::Number);
            i = j;
            continue;
        }
        if ident_start(b) {
            let mut j = i + 1;
            while j < len && ident_cont(bytes[j]) {
                j += 1;
            }
            let word = &text[i..j];
            let kind = if KEYWORDS.contains(&word) {
                TokenKind::Keyword
            } else if TYPES.contains(&word) {
                TokenKind::Type
            } else {
                let mut k = j;
                while k < len && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < len && bytes[k] == b'(' {
                    TokenKind::Call
                } else {
                    TokenKind::Plain
                }
            };
            push_span(&mut spans, i, j, kind);
            i = j;
            continue;
        }
        let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
        push_span(&mut spans, i, (i + ch_len).min(len), TokenKind::Plain);
        i = (i + ch_len).min(len);
    }
    spans
}

#[derive(Default)]
struct Document {
    file: Option<usize>,
    rows: Vec<Row>,
    request: Option<Receiver<anyhow::Result<Vec<Row>>>>,
    message: String,
    selected: Option<usize>,
    target: Option<u64>,
    jump: Option<usize>,
    goto_line: Option<u64>,
    restore: Option<f32>,
    mixed: bool,
    live: Option<(u64, Vec<u8>)>,
}

#[derive(Default)]
pub(super) struct Editor {
    filter: String,
    focus_filter: bool,
    focus_line: bool,
    goto: String,
    paths: BTreeMap<usize, PathBuf>,
    bookmarks: BTreeMap<usize, f32>,
    docs: Vec<Document>,
    active: usize,
}

impl Editor {
    fn active_doc(&self) -> Option<&Document> {
        self.docs.get(self.active)
    }
    fn index_of_file(&self, file: usize) -> Option<usize> {
        self.docs.iter().position(|d| d.file == Some(file))
    }
    fn index_of_assembly(&self) -> Option<usize> {
        self.docs.iter().position(|d| d.file.is_none())
    }
    fn close_doc(&mut self, index: usize) {
        if index >= self.docs.len() {
            return;
        }
        self.docs.remove(index);
        if self.docs.is_empty() {
            self.active = 0;
        } else if self.active > index {
            self.active -= 1;
        } else if self.active >= self.docs.len() {
            self.active = self.docs.len() - 1;
        }
    }
    pub(super) fn live_assembly(&mut self, at: u64, data: Vec<u8>) {
        let (rows, message) = match image::disassemble(at, &data) {
            Ok(code) => (
                code.into_iter().map(asm_row).collect(),
                "当前 PC 没有可解码的 Thumb 指令".to_owned(),
            ),
            Err(e) => (vec![], e.to_string()),
        };
        let idx = match self.index_of_assembly() {
            Some(i) => i,
            None => {
                self.docs.push(Document {
                    file: None,
                    restore: Some(0.),
                    ..Default::default()
                });
                self.docs.len() - 1
            }
        };
        let doc = &mut self.docs[idx];
        doc.request = None;
        doc.selected = None;
        doc.jump = Some(0);
        doc.target = Some(at);
        doc.goto_line = None;
        doc.message = message;
        doc.rows = rows;
        doc.live = Some((at, data));
        self.active = idx;
    }

    pub(super) fn focus_input(&mut self, filter: bool) {
        self.focus_filter = filter;
        self.focus_line = !filter;
    }
    pub(super) fn has_file(&self) -> bool {
        self.active_doc().is_some_and(|d| d.file.is_some())
    }
    pub(super) fn selected_breakpoint(&self) -> Option<u64> {
        let doc = self.active_doc()?;
        let row = doc.rows.get(doc.selected?)?;
        row.breakpoint()
    }
}

impl Row {
    fn breakpoint(&self) -> Option<u64> {
        self.address.filter(|at| *at % 2 == 0)
    }
}

fn asm_row(i: Instruction) -> Row {
    Row {
        line: i.line,
        address: Some(i.address),
        asm: true,
        text: format!("{:<14} {}", i.bytes, i.text),
        spans: Vec::new(),
        structural: false,
    }
}

// Syntactically a skeleton line (brace, bare `else`, or function signature), not a statement.
fn skeleton_shape(text: &str, next_nonempty: Option<&str>) -> bool {
    let s = text.trim();
    if s.is_empty()
        || s.starts_with('#')
        || s.starts_with("//")
        || s.starts_with("/*")
        || s.starts_with('*')
    {
        return false;
    }
    // Pure brace lines: "{", "}", "} }", plus struct/initializer closing "};".
    if s == "};" || s.chars().all(|c| c == '{' || c == '}' || c.is_whitespace()) {
        return true;
    }
    // Bare `else` (optionally with braces), not `else if (...)` or an inline statement.
    let no_braces = s
        .trim_matches(|c: char| c.is_whitespace() || c == '{' || c == '}')
        .trim();
    if no_braces == "else" {
        return true;
    }
    // Function signature followed by `{` on the next line; GCC maps function entry
    // instructions to the `{` line, leaving the signature line without an address.
    if let Some(next) = next_nonempty {
        if next.trim() == "{" && s.contains('(') && s.ends_with(')') {
            let first_word: String = s
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !matches!(
                first_word.as_str(),
                "if" | "else" | "while" | "for" | "switch" | "catch" | "do" | "return"
            ) {
                return true;
            }
        }
    }
    false
}

fn brace_events(spans: &[Span], text: &str) -> Vec<char> {
    let mut out = Vec::new();
    for span in spans {
        if matches!(
            span.kind,
            TokenKind::String | TokenKind::Comment | TokenKind::Preproc
        ) {
            continue;
        }
        if let Some(part) = text.get(span.start..span.end) {
            for ch in part.chars() {
                if ch == '{' || ch == '}' {
                    out.push(ch);
                }
            }
        }
    }
    out
}

// Decide which skeleton lines keep highlighting: only those belonging to a `{...}`
// block that actually contains machine instructions in the loaded image. A function
// that was garbage-collected from the ELF has no addresses in its block, so all of
// its signature/braces/else lines stay muted together.
fn skeleton_flags(source: &[String], spans: &[Vec<Span>], has_addr: &[bool]) -> Vec<bool> {
    let n = source.len();
    let mut next_nonempty = vec![None; n];
    let mut next = None;
    for i in (0..n).rev() {
        next_nonempty[i] = next;
        if !source[i].trim().is_empty() {
            next = Some(i);
        }
    }

    let mut blocks: Vec<(usize, usize)> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut opened = vec![None; n];
    let mut closed = vec![None; n];
    for i in 0..n {
        for ch in brace_events(&spans[i], &source[i]) {
            if ch == '{' {
                let id = blocks.len();
                // Unclosed blocks extend to EOF rather than collapsing to one line.
                blocks.push((i, n.saturating_sub(1)));
                stack.push(id);
                if opened[i].is_none() {
                    opened[i] = Some(id);
                }
            } else if let Some(id) = stack.pop() {
                blocks[id].1 = i;
                closed[i] = Some(id);
            }
        }
    }

    let block_has_addr: Vec<bool> = blocks
        .iter()
        .map(|&(s, e)| (s..=e.max(s)).any(|i| has_addr[i]))
        .collect();

    let mut flags = vec![false; n];
    for i in 0..n {
        let shape = skeleton_shape(
            &source[i],
            next_nonempty[i].map(|j| source[j].as_str()),
        );
        if !shape {
            continue;
        }
        let trimmed = source[i].trim();
        let ref_block = if let Some(id) = opened[i] {
            Some(id)
        } else if !trimmed.starts_with('}') {
            // Bare `else` or signature line: belongs to the block that follows it.
            next_nonempty[i].and_then(|j| opened[j])
        } else {
            // Closing brace line: belongs to the block it closes.
            closed[i]
        };
        flags[i] = ref_block.is_some_and(|id| block_has_addr[id]);
    }
    flags
}

fn identifier_at(text: &str, x: f32, left: f32, char_width: f32) -> Option<String> {
    if x < left || char_width <= 0. {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let mut idx = ((x - left) / char_width).floor() as usize;
    if idx >= chars.len() {
        idx = chars.len() - 1;
    }
    let is_ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if !is_ident(chars[idx]) {
        if idx > 0 && is_ident(chars[idx - 1]) {
            idx -= 1;
        } else {
            return None;
        }
    }
    let mut start = idx;
    while start > 0 && is_ident(chars[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < chars.len() && is_ident(chars[end]) {
        end += 1;
    }
    let name: String = chars[start..end].iter().collect();
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        None
    } else {
        Some(name)
    }
}

fn build(
    image: &Image,
    id: Option<usize>,
    local: Option<PathBuf>,
    mixed: bool,
    pc: u64,
) -> anyhow::Result<Vec<Row>> {
    let Some(id) = id else {
        return Ok(image
            .instructions([[pc, pc.saturating_add(256), 0]])?
            .into_iter()
            .map(asm_row)
            .collect());
    };
    let path = &image.files[id];
    let spans = &image.rows[path];
    let filename = local.unwrap_or_else(|| PathBuf::from(path));
    let source = match image::source(&filename) {
        Ok(lines) => lines,
        Err(e) => {
            if pc != 0 {
                let asm = build(image, None, None, false, pc)?;
                if !asm.is_empty() {
                    return Ok(asm);
                }
            }
            anyhow::bail!("{}  ·  {e}，请定位源文件", filename.display());
        }
    };
    let mut first = BTreeMap::new();
    for &[start, _, line] in spans {
        first.entry(line).or_insert(start);
    }
    let mut assembly: BTreeMap<u64, Vec<Row>> = BTreeMap::new();
    if mixed {
        // Decode only ELF sections. No SWD access and no UI thread work per instruction.
        for chunk in spans.chunks(128) {
            for ins in image.instructions(chunk.iter().copied())? {
                assembly.entry(ins.line).or_default().push(asm_row(ins));
            }
        }
    }
    let mut in_block = false;
    let spans_per_line: Vec<Vec<Span>> = source
        .iter()
        .map(|text| highlight_line(text, &mut in_block))
        .collect();
    let has_addr: Vec<bool> = (0..source.len())
        .map(|i| first.contains_key(&((i + 1) as u64)))
        .collect();
    let structural = skeleton_flags(&source, &spans_per_line, &has_addr);
    let mut rows = Vec::with_capacity(source.len());
    for (i, (((text, spans), structural), has)) in source
        .into_iter()
        .zip(spans_per_line)
        .zip(structural)
        .zip(has_addr)
        .enumerate()
    {
        let line = i as u64 + 1;
        rows.push(Row {
            line,
            address: if has {
                first.get(&line).copied()
            } else {
                None
            },
            asm: false,
            text,
            spans,
            structural,
        });
        if let Some(mut asm) = assembly.remove(&line) {
            rows.append(&mut asm)
        }
    }
    Ok(rows)
}

impl Desk {
    pub(super) fn open_first(&mut self) {
        self.editor.docs.clear();
        self.editor.active = 0;
        let Some(image) = &self.image else { return };
        let file = image
            .files
            .iter()
            .position(|s| s.rsplit('/').next() == Some("main.c"))
            .or_else(|| (!image.files.is_empty()).then_some(0));
        if let Some(file) = file {
            self.open(Some(file), None)
        } else {
            self.editor.docs.push(Document {
                file: None,
                message: "镜像没有源码行表，暂停后可查看 PC 附近的反汇编".into(),
                restore: Some(0.),
                ..Default::default()
            });
            self.editor.active = 0;
        }
    }

    fn load_doc(&mut self, index: usize, image: Arc<Image>, pc: Option<u64>) {
        let Some(file) = self.editor.docs.get(index).and_then(|d| d.file) else {
            // Assembly view: no background source loading needed unless a PC is given.
            let Some(doc) = self.editor.docs.get_mut(index) else {
                return;
            };
            doc.rows.clear();
            doc.selected = None;
            doc.target = pc;
            doc.jump = None;
            doc.goto_line = None;
            doc.restore = Some(0.);
            doc.request = None;
            doc.live = None;
            if image.is_machine() {
                doc.message = "等待目标指令数据…".into();
                return;
            }
            doc.message = "正在读取反汇编…".into();
            let (tx, rx) = mpsc::channel();
            doc.request = Some(rx);
            let at = pc.unwrap_or_default() & !1;
            std::thread::spawn(move || {
                let rows = build(&image, None, None, false, at);
                let _ = tx.send(rows);
            });
            return;
        };
        let local = self
            .editor
            .paths
            .entry(file)
            .or_insert_with(|| image.source_path(file))
            .clone();
        let mixed = self.editor.docs.get(index).is_some_and(|d| d.mixed);
        let restore = self.editor.bookmarks.get(&file).copied().or(Some(0.));
        let Some(doc) = self.editor.docs.get_mut(index) else {
            return;
        };
        doc.rows.clear();
        doc.selected = None;
        doc.target = pc;
        doc.jump = None;
        doc.goto_line = None;
        doc.restore = restore;
        doc.request = None;
        doc.live = None;
        doc.message = "正在读取源码与符号…".into();
        let (tx, rx) = mpsc::channel();
        doc.request = Some(rx);
        let pc = pc.unwrap_or_default() & !1;
        std::thread::spawn(move || {
            let rows = build(&image, Some(file), Some(local), mixed, pc);
            let _ = tx.send(rows);
        });
    }

    fn open(&mut self, file: Option<usize>, pc: Option<u64>) {
        let Some(image) = self.image.clone() else {
            return;
        };
        if file.is_none() {
            if let Some(idx) = self.editor.index_of_assembly() {
                if let Some((at, data)) = self.editor.docs[idx].live.clone() {
                    if Some(at) == pc {
                        self.editor.active = idx;
                        self.editor.live_assembly(at, data);
                        return;
                    }
                }
            }
        }
        let idx = match file {
            Some(id) => match self.editor.index_of_file(id) {
                Some(i) => {
                    self.editor.active = i;
                    i
                }
                None => {
                    let doc = Document {
                        file: Some(id),
                        restore: self.editor.bookmarks.get(&id).copied().or(Some(0.)),
                        ..Default::default()
                    };
                    self.editor.docs.push(doc);
                    let i = self.editor.docs.len() - 1;
                    self.editor.active = i;
                    i
                }
            },
            None => match self.editor.index_of_assembly() {
                Some(i) => {
                    self.editor.active = i;
                    i
                }
                None => {
                    self.editor.docs.push(Document {
                        file: None,
                        restore: Some(0.),
                        ..Default::default()
                    });
                    let i = self.editor.docs.len() - 1;
                    self.editor.active = i;
                    i
                }
            },
        };
        let need_load = self.editor.docs[idx].rows.is_empty() || pc.is_some();
        if need_load {
            self.load_doc(idx, image, pc);
        }
    }

    fn open_file_tab(&mut self, id: usize) {
        if let Some(idx) = self.editor.index_of_file(id) {
            self.editor.active = idx;
        } else {
            self.open(Some(id), None);
        }
    }

    pub(super) fn follow(&mut self, pc: u64) {
        let Some(img) = self.image.clone() else {
            return;
        };
        let file = img.location(pc).map(|p| p.0);
        if let Some(id) = file {
            if let Some(idx) = self.editor.index_of_file(id) {
                self.editor.active = idx;
                let doc = &mut self.editor.docs[idx];
                if doc.request.is_some() && doc.target.is_some() {
                    doc.target = Some(pc);
                    return;
                }
                let loaded_ok = !doc.rows.is_empty()
                    && (!doc.rows[0].asm
                        || doc.rows.iter().any(|row| row.address == Some(pc & !1)));
                if loaded_ok {
                    doc.target = Some(pc);
                    doc.goto_line = None;
                    return;
                }
                self.load_doc(idx, img, Some(pc));
            } else {
                self.open(Some(id), Some(pc));
            }
        } else if let Some(idx) = self.editor.index_of_assembly() {
            self.editor.active = idx;
            let doc = &mut self.editor.docs[idx];
            if doc.request.is_some() && doc.target.is_some() {
                doc.target = Some(pc);
                return;
            }
            if doc.live.as_ref().is_some_and(|(at, _)| *at == pc & !1) {
                doc.target = Some(pc);
                doc.goto_line = None;
                return;
            }
            self.load_doc(idx, img, Some(pc));
        } else {
            self.open(None, Some(pc));
        }
    }

    pub(super) fn jump_to_function(&mut self, name: &str) {
        let Some(image) = self.image.clone() else {
            return;
        };
        let Some(&addr) = image.functions.get(name) else {
            return;
        };
        if let Some((file, line)) = image.location(addr) {
            self.open_file_tab(file);
            let active = self.editor.active;
            let doc = &mut self.editor.docs[active];
            doc.goto_line = Some(line);
            if !doc.rows.is_empty() {
                doc.jump = doc.rows.iter().position(|r| !r.asm && r.line == line);
                doc.selected = doc.jump;
                doc.goto_line = None;
            }
        } else {
            self.open(None, Some(addr));
            self.note(Tone::Info,
                format!("函数 {name} @ 0x{addr:08X} 没有源码行信息，显示反汇编"),
            );
        }
    }

    pub(super) fn files(&mut self, ui: &mut Ui) {
        let Some(img) = self.image.clone().filter(|img| !img.files.is_empty()) else {
            ui.weak("打开带 DWARF 的 ELF 查看源码。");
            return;
        };
        let filter =
            ui.add(egui::TextEdit::singleline(&mut self.editor.filter).hint_text("过滤文件路径"));
        if std::mem::take(&mut self.editor.focus_filter) {
            filter.request_focus();
        }
        let filter = filter.on_hover_text("查找源码   Ctrl+Shift+R");
        let key = self.editor.filter.to_lowercase();
        let active_file = self.editor.active_doc().and_then(|d| d.file);
        let open: Vec<usize> = self
            .editor
            .docs
            .iter()
            .filter_map(|d| d.file)
            .collect();
        ScrollArea::both().show(ui, |ui| {
            for (i, path) in img.files.iter().enumerate() {
                if !key.is_empty() && !path.to_lowercase().contains(&key) {
                    continue;
                }
                let name = path.rsplit('/').next().unwrap_or(path);
                let is_active = active_file == Some(i);
                let text = if is_active {
                    RichText::new(name)
                } else if open.contains(&i) {
                    RichText::new(name).color(pal().blue)
                } else {
                    RichText::new(name)
                };
                if ui
                    .selectable_label(is_active, text)
                    .on_hover_text(path)
                    .clicked()
                {
                    ui.memory_mut(|m| m.surrender_focus(filter.id));
                    self.open_file_tab(i)
                }
            }
        });
    }
    pub(super) fn breakpoint_list(&mut self, ui: &mut Ui) {
        if self.breakpoints.is_empty() {
            ui.weak("点击源码或汇编左侧圆点设置硬件断点。");
        }
        ScrollArea::both().show(ui, |ui| {
            for at in self.breakpoints.clone() {
                ui.horizontal(|ui| {
                    if ui.link(format!("0x{at:08X}")).clicked() {
                        self.follow(at)
                    }
                    if ui.add_enabled(!self.busy, Button::new("移除")).clicked() {
                        self.submit(Command::Breakpoint(at, false))
                    }
                });
            }
        });
    }
    pub(super) fn source(&mut self, ui: &mut Ui) {
        let Some(image) = self.image.clone() else {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.32);
                ui.heading("打开 ARM ELF / AXF");
                ui.weak("离线浏览源码与 Thumb 反汇编，连接探针后可设置硬件断点。");
                if ui
                    .add_enabled(!self.busy, Button::new("选择文件"))
                    .clicked()
                {
                    if let Some(path) = FileDialog::new()
                        .add_filter("ELF", &["elf", "axf", "out"])
                        .pick_file()
                    {
                        self.submit(Command::Load(path))
                    }
                }
            });
            return;
        };
        let pc = match &self.state {
            State::Halted { pc, .. } => Some(u64::from(*pc) & !1),
            _ => None,
        };

        if self.editor.docs.is_empty() {
            ui.weak("从左侧文件列表打开源码文件。");
            return;
        }
        let tabs: Vec<(usize, String, String)> = self
            .editor
            .docs
            .iter()
            .enumerate()
            .map(|(i, d)| match d.file {
                Some(id) => {
                    let path = self
                        .editor
                        .paths
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| PathBuf::from(&image.files[id]));
                    let short = path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| image.files[id].clone());
                    (i, short, path.display().to_string())
                }
                None => (i, "反汇编".into(), "Thumb 反汇编".into()),
            })
            .collect();
        let active_index = self.editor.active;
        let mut switch = None;
        let mut close = None;
        ScrollArea::horizontal()
            .id_salt("editor-tabs")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, short, full) in &tabs {
                        let active = *i == active_index;
                        let resp = ui
                            .selectable_label(active, short)
                            .on_hover_text(format!("{full}\n双击函数名可跳转到函数实现"));
                        if resp.clicked() {
                            switch = Some(*i);
                        }
                        if resp.clicked_by(egui::PointerButton::Middle) {
                            close = Some(*i);
                        }
                        if ui
                            .add(Button::new("×").frame(false).small())
                            .on_hover_text("关闭标签")
                            .clicked()
                        {
                            close = Some(*i);
                        }
                    }
                });
            });
        if let Some(i) = switch {
            self.editor.active = i;
        }
        if let Some(i) = close {
            self.editor.close_doc(i);
        }
        if self.editor.docs.is_empty() {
            return;
        }

        let active = self.editor.active;
        let file = self.editor.docs[active].file;
        let mut reload: Option<Option<u64>> = None;
        let mut follow_click = false;
        let mut asm_click = false;
        ui.horizontal_wrapped(|ui| {
            if let Some(i) = file {
                let path = self
                    .editor
                    .paths
                    .get(&i)
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from(&image.files[i]));
                let label = path.display().to_string();
                ui.add(egui::Label::new(RichText::new(&label).color(pal().blue)).truncate())
                    .on_hover_text(label);
                if !self.editor.docs[active].rows.is_empty()
                    && self.editor.docs[active].rows[0].asm
                {
                    ui.colored_label(pal().amber, "源码未找到，显示汇编");
                }
                if ui
                    .checkbox(&mut self.editor.docs[active].mixed, "内联汇编")
                    .changed()
                {
                    reload = Some(None);
                }
                if ui.button("定位文件").clicked() {
                    if let Some(local) = FileDialog::new().pick_file() {
                        self.editor.paths.insert(i, local);
                        reload = Some(pc);
                    }
                }
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.editor.goto)
                        .desired_width(55.)
                        .hint_text("行号")
                        .return_key(None::<egui::KeyboardShortcut>),
                );
                if std::mem::take(&mut self.editor.focus_line) {
                    self.editor.goto.clear();
                    field.request_focus();
                }
                let enter = field.has_focus()
                    && !ime_committing(ui)
                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui
                    .button("跳转")
                    .on_hover_text("跳转到行   Ctrl+L")
                    .clicked()
                    || enter
                {
                    if let Ok(line) = self.editor.goto.parse::<u64>() {
                        let doc = &mut self.editor.docs[active];
                        doc.jump = doc.rows.iter().position(|r| !r.asm && r.line == line);
                        doc.selected = doc.jump;
                    }
                }
            }
            if file.is_none() {
                ui.colored_label(pal().blue, "Thumb 反汇编");
            }
            if pc.is_some() {
                if ui.button("跟随 PC").clicked() {
                    follow_click = true;
                }
                if ui.button("仅反汇编").clicked() {
                    asm_click = true;
                }
            }
        });
        if follow_click {
            if let Some(at) = pc {
                self.follow(at);
            }
        }
        if let Some(pc_opt) = reload {
            let idx = self.editor.active;
            self.load_doc(idx, image.clone(), pc_opt);
        }
        if asm_click {
            if let Some(at) = pc {
                self.open(None, Some(at));
            }
        }

        let can_toggle = !self.busy
            && self.connected()
            && self.confirmation.is_none()
            && !self.toolbar.help_open();
        let ed = &mut self.editor;
        let active = ed.active;
        let doc = &mut ed.docs[active];
        if let Some(rx) = doc.request.take() {
            use mpsc::TryRecvError;
            match rx.try_recv() {
                Ok(Ok(rows)) => {
                    doc.rows = rows;
                    doc.message = "此处没有可显示的指令".into();
                }
                Ok(Err(e)) => {
                    doc.message = e.to_string();
                }
                Err(TryRecvError::Disconnected) => {
                    doc.message = "读取任务中断".into();
                }
                Err(TryRecvError::Empty) => {
                    doc.request = Some(rx);
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(30));
                }
            }
        }
        if doc.rows.is_empty() {
            ui.weak(&doc.message);
            return;
        }
        if let Some(at) = doc.target.take() {
            let loc = image.location(at);
            doc.jump = doc
                .rows
                .iter()
                .position(|r| r.asm && r.address == Some(at))
                .or_else(|| {
                    doc.rows
                        .iter()
                        .position(|r| !r.asm && loc == doc.file.map(|i| (i, r.line)))
                });
        }
        if let Some(line) = doc.goto_line.take() {
            doc.jump = doc.rows.iter().position(|r| !r.asm && r.line == line);
            doc.selected = doc.jump;
        }
        let doc_file = doc.file;
        let pc_line = pc.and_then(|at| image.location(at));
        let mut toggle = None;
        let mut open_fn = None;
        ui.spacing_mut().item_spacing.y = 0.;
        let char_width = ui
            .fonts(|f| f.glyph_width(&egui::FontId::monospace(13.), 'M'))
            .max(1.);
        let mut scroll = ScrollArea::both()
            .id_salt(("listing", doc_file))
            .auto_shrink([false, false]);
        if let Some(row) = doc.jump.take() {
            scroll = scroll
                .vertical_scroll_offset((row as f32 * 21. - ui.available_height() * 0.4).max(0.))
        } else if let Some(offset) = doc.restore.take() {
            scroll = scroll.vertical_scroll_offset(offset)
        }
        doc.restore = None;
        let output = scroll.show_rows(ui, 21., doc.rows.len(), |ui, visible| {
            let painter = ui.painter().clone();
            for n in visible {
                let row = &doc.rows[n];
                let width = (row.text.len() as f32 * 8. + 175.).max(ui.available_width());
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, 21.), egui::Sense::hover());
                let row_hit = ui.interact(
                    egui::Rect::from_min_max(rect.min + egui::vec2(19., 0.), rect.max),
                    ui.id().with(("line", n)),
                    egui::Sense::click(),
                );
                if row_hit.clicked() {
                    doc.selected = Some(n);
                }
                if row_hit.double_clicked() && !row.asm {
                    if let Some(pos) = row_hit.interact_pointer_pos() {
                        if let Some(name) =
                            identifier_at(&row.text, pos.x, rect.left() + 158., char_width)
                        {
                            open_fn = Some(name);
                        }
                    }
                }
                if doc.selected == Some(n) {
                    painter.rect_filled(rect, 0., pal().line_select_bg);
                }
                let active_row = if row.asm {
                    pc.is_some() && pc == row.address
                } else {
                    pc_line.is_some() && pc_line == doc.file.map(|id| (id, row.line))
                };
                let at = |x| egui::pos2(rect.left() + x, rect.center().y);
                if active_row {
                    painter.rect_filled(rect, 0., pal().pc_line_bg);
                }
                if doc.selected == Some(n) {
                    painter.rect_filled(
                        egui::Rect::from_min_size(rect.min, egui::vec2(2., rect.height())),
                        0.,
                        pal().blue,
                    );
                }
                let draw = |x, s: &str, color| {
                    painter.text(
                        at(x),
                        egui::Align2::LEFT_CENTER,
                        s,
                        egui::FontId::monospace(13.),
                        color,
                    );
                };
                if active_row {
                    draw(18., ">", pal().amber)
                }
                if !row.asm {
                    draw(30., &format!("{:5}", row.line), pal().muted)
                }
                if let Some(addr) = row.address {
                    draw(
                        79.,
                        &format!("{addr:08X}"),
                        if active_row { pal().amber } else { pal().blue },
                    );
                    if row.breakpoint().is_some() {
                        let set = self.breakpoints.contains(&addr);
                        let hit = ui.interact(
                            egui::Rect::from_center_size(at(9.), egui::vec2(18., 20.)),
                            ui.id().with(n),
                            egui::Sense::click(),
                        );
                        painter.circle_filled(
                            at(9.),
                            if set { 5. } else { 3. },
                            if set || hit.hovered() {
                                pal().red
                            } else {
                                pal().bp_idle
                            },
                        );
                        let hit = hit.on_hover_text("切换断点   Ctrl+Shift+B / F9");
                        if hit.clicked() {
                            doc.selected = Some(n);
                        }
                        if can_toggle && hit.clicked() {
                            toggle = Some((addr, !set))
                        }
                    }
                }
                if row.asm {
                    draw(173., &row.text, pal().green);
                } else if row.address.is_none() && !row.structural {
                    // Statements with no emitted instructions stay muted; skeleton
                    // lines highlight only inside blocks that exist in the image.
                    draw(158., &row.text, pal().code_muted);
                } else if row.spans.is_empty() {
                    draw(158., &row.text, pal().syn_default);
                } else {
                    let mut x = 158.;
                    for span in &row.spans {
                        let Some(part) = row.text.get(span.start..span.end) else {
                            continue;
                        };
                        if part.is_empty() {
                            continue;
                        }
                        let color = match span.kind {
                            TokenKind::Keyword => pal().syn_keyword,
                            TokenKind::Type => pal().syn_type,
                            TokenKind::String => pal().syn_string,
                            TokenKind::Number => pal().syn_number,
                            TokenKind::Comment => pal().syn_comment,
                            TokenKind::Preproc => pal().syn_preproc,
                            TokenKind::Call => pal().syn_call,
                            TokenKind::Plain => pal().syn_default,
                        };
                        let drawn = painter.text(
                            at(x),
                            egui::Align2::LEFT_CENTER,
                            part,
                            egui::FontId::monospace(13.),
                            color,
                        );
                        x += drawn.width();
                    }
                }
            }
        });
        if let Some(id) = doc_file {
            ed.bookmarks.insert(id, output.state.offset.y);
        }
        if let Some((at, set)) = toggle {
            self.submit(Command::Breakpoint(at, set))
        }
        if let Some(name) = open_fn {
            self.jump_to_function(&name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifier_under_cursor_is_extracted() {
        let line = "    status = HAL_GPIO_Init(GPIOA, &cfg);";
        let left = 0.;
        let w = 8.;
        let at = |col: usize| (col as f32 + 0.5) * w;
        assert_eq!(
            identifier_at(line, at(18), left, w).as_deref(),
            Some("HAL_GPIO_Init")
        );
        assert_eq!(
            identifier_at(line, at(4), left, w).as_deref(),
            Some("status")
        );
        assert_eq!(identifier_at(line, at(11), left, w), None);
        assert_eq!(identifier_at("    1234;", at(4), left, w), None);
        assert_eq!(identifier_at("    x", at(99), left, w).as_deref(), Some("x"));
    }

    #[test]
    fn lightweight_highlighter_classifies_tokens_and_block_comments() {
        let mut in_block = false;
        let line = "static int x = 0x10; // note";
        let spans = highlight_line(line, &mut in_block);
        let tokens: Vec<(TokenKind, &str)> = spans
            .iter()
            .map(|s| (s.kind, &line[s.start..s.end]))
            .collect();
        assert!(tokens.contains(&(TokenKind::Keyword, "static")));
        assert!(tokens.contains(&(TokenKind::Type, "int")));
        assert!(tokens.contains(&(TokenKind::Number, "0x10")));
        assert!(tokens.contains(&(TokenKind::Comment, "// note")));
        let call = "    status = HAL_GPIO_Init(GPIOA, \"ok\");";
        let spans = highlight_line(call, &mut in_block);
        assert!(spans.iter().any(|s| s.kind == TokenKind::Call
            && &call[s.start..s.end] == "HAL_GPIO_Init"));
        assert!(spans.iter().any(|s| s.kind == TokenKind::String
            && &call[s.start..s.end] == "\"ok\""));

        let spans = highlight_line("/* start", &mut in_block);
        assert!(in_block);
        assert_eq!(spans[0].kind, TokenKind::Comment);
        let line = "still */ return 1;";
        let spans = highlight_line(line, &mut in_block);
        assert!(!in_block);
        assert!(spans
            .iter()
            .any(|s| s.kind == TokenKind::Keyword && &line[s.start..s.end] == "return"));
        assert!(spans.iter().any(|s| s.kind == TokenKind::Number
            && &line[s.start..s.end] == "1"));
    }

    fn flags_for(code: &str, with_addr: &[usize]) -> Vec<bool> {
        let lines: Vec<String> = code.lines().map(str::to_owned).collect();
        let mut in_block = false;
        let spans: Vec<Vec<Span>> = lines
            .iter()
            .map(|l| highlight_line(l, &mut in_block))
            .collect();
        let has_addr: Vec<bool> = (0..lines.len())
            .map(|i| with_addr.contains(&(i + 1)))
            .collect();
        skeleton_flags(&lines, &spans, &has_addr)
    }

    #[test]
    fn skeleton_shape_only_matches_blocks_else_and_signatures() {
        assert!(skeleton_shape(
            "void HAL_GPIO_WritePin(GPIO_TypeDef *GPIOx, uint16_t GPIO_Pin)",
            Some("{")
        ));
        assert!(skeleton_shape("static int add(int a, int b)", Some("  {")));
        assert!(skeleton_shape("{", None));
        assert!(skeleton_shape("}", None));
        assert!(skeleton_shape("} else {", None));
        assert!(skeleton_shape("else", None));
        assert!(skeleton_shape("};", None));

        assert!(!skeleton_shape("GPIOx->BSRR = GPIO_Pin;", Some("{")));
        assert!(!skeleton_shape("assert_param(IS_GPIO_PIN(GPIO_Pin));", Some("}")));
        assert!(!skeleton_shape("else if (PinState > 0)", Some("{")));
        assert!(!skeleton_shape("if (PinState != GPIO_PIN_RESET)", Some("{")));
        assert!(!skeleton_shape("while (running)", Some("{")));
        assert!(!skeleton_shape("return HAL_OK;", None));
        assert!(!skeleton_shape("/* Check the parameters */", Some("{")));
        assert!(!skeleton_shape("#include \"gpio.h\"", None));
    }

    #[test]
    fn live_function_skeleton_lights_but_unused_function_stays_muted() {
        // Mirrors HAL_GPIO_WritePin: addresses only on `{`, `if`, statements, last `}`.
        let live = "\
void HAL_GPIO_WritePin(GPIO_TypeDef *GPIOx, uint16_t GPIO_Pin)
{
  assert_param(IS_GPIO_PIN(GPIO_Pin));
  if (PinState != GPIO_PIN_RESET)
  {
    GPIOx->BSRR = GPIO_Pin;
  }
  else
  {
    GPIOx->BSRR = (uint32_t)GPIO_Pin << 16U;
  }
}";
        // 1-based line numbers with instruction address: `{`(2), `if`(4), bsrr(6), else-bsrr(10), last `}`(12).
        let f = flags_for(live, &[2, 4, 6, 10, 12]);
        assert_eq!(
            f,
            vec![
                true, // 0: signature (uses following function body block)
                true, // 1: function `{` (function body has instructions)
                false, // 2: assert_param (statement, not skeleton)
                false, // 3: if (statement, not skeleton)
                true, // 4: if `{` (if block contains line 6)
                false, // 5: bsrr (statement)
                true, // 6: if `}` (closes if block containing line 6)
                true, // 7: `else` (uses following else block containing line 10)
                true, // 8: else `{`
                false, // 9: bsrr (statement)
                true, // 10: else `}` (closes else block containing line 10)
                true, // 11: final `}`
            ]
        );

        // Whole function absent from the ELF (no address on any line, like ReadPin).
        let dead = "\
GPIO_PinState HAL_GPIO_ReadPin(GPIO_TypeDef *GPIOx, uint16_t GPIO_Pin)
{
  GPIO_PinState bitstatus;
  if ((GPIOx->IDR & GPIO_Pin) != 0x00U)
  {
    bitstatus = GPIO_PIN_SET;
  }
  else
  {
    bitstatus = GPIO_PIN_RESET;
  }
  return bitstatus;
}";
        let fd = flags_for(dead, &[]);
        assert!(fd.iter().all(|&v| !v), "unused function must have zero highlighted skeleton lines");

        // Live outer function containing a dead inner block: inner braces stay muted.
        let mixed = "\
int f(int x)
{
  if (x)
  {
    return 1;
  }
  if (0)
  {
    return 2;
  }
  return 0;
}";
        // Addresses on lines 1 (signature), 3 (if x), 5 (return 1), 11 (return 0).
        let fm = flags_for(mixed, &[1, 3, 5, 11]);
        assert!(fm[0], "outer signature lights");
        assert!(fm[1] && fm[3] && fm[5], "live outer and if(x) braces light");
        assert!(!fm[8] && !fm[10], "dead if(0) block braces must stay muted");
    }

    #[test]
    fn closing_tabs_keeps_active_document_valid() {
        let mut ed = Editor::default();
        ed.docs.push(Document {
            file: Some(0),
            ..Default::default()
        });
        ed.docs.push(Document {
            file: Some(1),
            ..Default::default()
        });
        ed.docs.push(Document {
            file: None,
            ..Default::default()
        });
        ed.active = 2;
        ed.close_doc(0);
        assert_eq!(ed.docs.len(), 2);
        assert_eq!(ed.active, 1);
        assert_eq!(ed.docs[ed.active].file, None);
        ed.close_doc(1);
        assert_eq!(ed.active, 0);
        assert_eq!(ed.docs[0].file, Some(1));
        ed.close_doc(0);
        assert!(ed.docs.is_empty());
        assert_eq!(ed.active, 0);
    }
}

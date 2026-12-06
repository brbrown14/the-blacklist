//! The chunker (`docs/03-processing-rag-prep/chunking.md`).
//!
//! A document becomes sections (by heading), sections become atoms
//! (sentences, list items, table rows, lyric stanzas), and atoms are packed
//! greedily up to `target_tokens`. A chunk never exceeds `max_tokens`, never
//! crosses a section boundary except when small sibling sections are packed
//! together, and repeats at most two sentences of its predecessor.

use bb_core::config::ChunkConfig;
use bb_core::text::BlockKind;
use unicode_segmentation::UnicodeSegmentation;

use crate::normalize::{CleanBlock, CleanLink, Normalized};
use crate::tokens::TokenCounter;

/// Heading path of the chunk that holds a profile's labelled fields.
pub const PROFILE_HEADING: &str = "Profile";

/// Levels of headings kept in `heading_path`.
const MAX_PATH_LEVELS: usize = 4;

/// Characters kept of each heading in `heading_path`.
const MAX_HEADING_CHARS: usize = 80;

/// A link inside a chunk (byte range of the chunk text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkLink {
    /// Start byte.
    pub start: usize,
    /// End byte (exclusive).
    pub end: usize,
    /// Target.
    pub href: String,
}

/// One chunk, before it has an ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    /// `History > 1994–1999 > Controversy`.
    pub heading_path: Option<String>,
    /// Chunk text.
    pub text: String,
    /// Token count of `text`.
    pub token_count: usize,
    /// Links inside `text`.
    pub links: Vec<ChunkLink>,
    /// Length of the prefix repeated from the previous chunk.
    pub overlap_bytes: usize,
}

/// Result of chunking a document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChunkOutput {
    /// Chunks in document order (`seq` is the index).
    pub chunks: Vec<Chunk>,
    /// The document was cut at `max_doc_bytes` or `max_chunks_per_doc`.
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AtomKind {
    Sentence,
    ListItem,
    Row,
    Stanza,
}

#[derive(Debug, Clone)]
struct Atom {
    text: String,
    tokens: usize,
    /// Separator written before this atom when it is not first in a chunk.
    sep: &'static str,
    links: Vec<CleanLink>,
    kind: AtomKind,
    /// Stay with the previous atom when the chunk still fits `max_tokens`.
    glue: bool,
    /// For list items: the atom that introduces the list.
    lead_in: Option<usize>,
}

#[derive(Debug, Clone, Default)]
struct Section {
    path: Vec<String>,
    /// Level of the heading that opened the section; 0 before any heading.
    level: u8,
    atoms: Vec<Atom>,
    no_overlap: bool,
}

#[derive(Debug, Clone, Default)]
struct Proto {
    atoms: Vec<usize>,
    /// Leading atoms repeated from the previous chunk.
    overlap: usize,
    /// Tokens of the atoms that are not overlap.
    own_tokens: usize,
    total_tokens: usize,
    /// A piece of an atom that was too large on its own.
    raw: Option<String>,
}

#[derive(Debug, Clone)]
struct Built {
    path: Vec<String>,
    level: u8,
    text: String,
    links: Vec<ChunkLink>,
    tokens: usize,
    overlap_bytes: usize,
    /// The only chunk of its section.
    sole: bool,
    no_overlap: bool,
    inlined_heading: bool,
}

fn truncate_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => s[..i].trim_end().to_owned(),
        None => s.to_owned(),
    }
}

fn heading_path(path: &[String]) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let from = path.len().saturating_sub(MAX_PATH_LEVELS);
    Some(path[from..].join(" > "))
}

fn sentence_atoms(
    block: &CleanBlock,
    tok: &dyn TokenCounter,
    glue_first: bool,
    out: &mut Vec<Atom>,
) {
    let mut first = true;
    for (off, piece) in block.text.split_sentence_bound_indices() {
        let lead = piece.len() - piece.trim_start().len();
        let text = piece.trim();
        if text.is_empty() {
            continue;
        }
        let start = off + lead;
        let end = start + text.len();
        let links = block
            .links
            .iter()
            .filter(|l| l.start >= start && l.start < end)
            .map(|l| CleanLink {
                start: l.start - start,
                end: l.end.min(end) - start,
                href: l.href.clone(),
            })
            .collect();
        out.push(Atom {
            text: text.to_owned(),
            tokens: tok.count(text),
            sep: if first { "\n\n" } else { " " },
            links,
            kind: AtomKind::Sentence,
            glue: first && glue_first,
            lead_in: None,
        });
        first = false;
    }
}

fn table_atoms(block: &CleanBlock, tok: &dyn TokenCounter, out: &mut Vec<Atom>) {
    let push = |text: String, sep: &'static str, out: &mut Vec<Atom>| {
        if !text.is_empty() {
            let tokens = tok.count(&text);
            out.push(Atom {
                text,
                tokens,
                sep,
                links: Vec::new(),
                kind: AtomKind::Row,
                glue: false,
                lead_in: None,
            });
        }
    };
    if let Some(label) = &block.label {
        push(label.clone(), "\n\n", out);
    }
    let Some(rows) = &block.rows else {
        // A table without row data: keep its text, one line per row.
        for (i, line) in block.text.lines().enumerate() {
            push(
                line.trim().to_owned(),
                if i == 0 { "\n\n" } else { "\n" },
                out,
            );
        }
        return;
    };
    let header: Option<&Vec<String>> = if rows.len() > 1 { rows.first() } else { None };
    let body = if header.is_some() {
        &rows[1..]
    } else {
        &rows[..]
    };
    for (i, row) in body.iter().enumerate() {
        let mut cells: Vec<String> = Vec::with_capacity(row.len());
        for (c, cell) in row.iter().enumerate() {
            if cell.is_empty() {
                continue;
            }
            match header.and_then(|h| h.get(c)).filter(|h| !h.is_empty()) {
                Some(h) => cells.push(format!("{h}: {cell}")),
                None => cells.push(cell.clone()),
            }
        }
        push(
            cells.join("; "),
            if i == 0 && block.label.is_none() {
                "\n\n"
            } else {
                "\n"
            },
            out,
        );
    }
}

fn build_sections(
    doc: &Normalized,
    cfg: &ChunkConfig,
    tok: &dyn TokenCounter,
) -> (Vec<Section>, Vec<Atom>, bool) {
    let mut sections: Vec<Section> = vec![Section::default()];
    let mut profile: Vec<Atom> = Vec::new();
    let mut stack: Vec<(u8, String)> = Vec::new();
    let mut bytes = 0usize;
    let mut truncated = false;
    // Index (in the current section) of the atom before the current list run.
    let mut list_lead: Option<usize> = None;
    let mut in_list = false;

    let path_of = |stack: &[(u8, String)]| {
        stack
            .iter()
            .map(|(_, t)| t.clone())
            .collect::<Vec<String>>()
    };

    for block in &doc.blocks {
        bytes += block.text.len();
        if cfg.max_doc_bytes > 0 && bytes > cfg.max_doc_bytes {
            truncated = true;
            break;
        }
        if block.kind != BlockKind::ListItem {
            in_list = false;
            list_lead = None;
        }
        match block.kind {
            BlockKind::Heading => {
                let level = block.heading_level.unwrap_or(2).clamp(1, 6);
                while stack.last().is_some_and(|(l, _)| *l >= level) {
                    stack.pop();
                }
                stack.push((level, truncate_chars(&block.text, MAX_HEADING_CHARS)));
                sections.push(Section {
                    path: path_of(&stack),
                    level,
                    atoms: Vec::new(),
                    no_overlap: false,
                });
            }
            BlockKind::Field => {
                let text = match &block.label {
                    Some(l) => format!("{l}: {}", block.text),
                    None => block.text.clone(),
                };
                let shift = text.len() - block.text.len();
                let links = block
                    .links
                    .iter()
                    .map(|l| CleanLink {
                        start: l.start + shift,
                        end: l.end + shift,
                        href: l.href.clone(),
                    })
                    .collect();
                let tokens = tok.count(&text);
                profile.push(Atom {
                    text,
                    tokens,
                    sep: "\n",
                    links,
                    kind: AtomKind::Row,
                    glue: false,
                    lead_in: None,
                });
            }
            BlockKind::Lyrics => {
                // One song is one section; it is cut between stanzas only.
                let mut path = path_of(&stack);
                if let Some(l) = &block.label {
                    path.push(truncate_chars(l, MAX_HEADING_CHARS));
                }
                let level = stack.last().map_or(0, |(l, _)| *l);
                let mut s = Section {
                    path,
                    level,
                    atoms: Vec::new(),
                    no_overlap: true,
                };
                for stanza in block.text.split("\n\n") {
                    let stanza = stanza.trim();
                    if stanza.is_empty() {
                        continue;
                    }
                    s.atoms.push(Atom {
                        text: stanza.to_owned(),
                        tokens: tok.count(stanza),
                        sep: "\n\n",
                        links: Vec::new(),
                        kind: AtomKind::Stanza,
                        glue: false,
                        lead_in: None,
                    });
                }
                sections.push(s);
                // What follows the song continues under the same headings.
                sections.push(Section {
                    path: path_of(&stack),
                    level,
                    atoms: Vec::new(),
                    no_overlap: false,
                });
            }
            BlockKind::Table => {
                if let Some(s) = sections.last_mut() {
                    table_atoms(block, tok, &mut s.atoms);
                }
            }
            BlockKind::ListItem => {
                if let Some(s) = sections.last_mut() {
                    if !in_list {
                        in_list = true;
                        list_lead = s
                            .atoms
                            .len()
                            .checked_sub(1)
                            .filter(|i| s.atoms[*i].kind == AtomKind::Sentence);
                    }
                    s.atoms.push(Atom {
                        text: block.text.clone(),
                        tokens: tok.count(&block.text),
                        sep: "\n",
                        links: block.links.clone(),
                        kind: AtomKind::ListItem,
                        glue: false,
                        lead_in: list_lead,
                    });
                }
            }
            BlockKind::Quote | BlockKind::Caption => {
                if let Some(s) = sections.last_mut() {
                    sentence_atoms(block, tok, true, &mut s.atoms);
                }
            }
            BlockKind::Paragraph | BlockKind::RawHtml => {
                if let Some(s) = sections.last_mut() {
                    sentence_atoms(block, tok, false, &mut s.atoms);
                }
            }
        }
    }
    sections.retain(|s| !s.atoms.is_empty());
    (sections, profile, truncated)
}

/// Splits a text that is too large on its own into pieces of at most `max`
/// tokens, at whitespace where there is any.
fn hard_split(text: &str, max: usize, tok: &dyn TokenCounter, out: &mut Vec<String>) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if tok.count(text) <= max || text.chars().count() <= 1 {
        out.push(text.to_owned());
        return;
    }
    let mid = bb_core::text::floor_char_boundary(text, text.len() / 2);
    let cut = match text[mid..].find(char::is_whitespace) {
        Some(i) => mid + i,
        None => match text[..mid].rfind(char::is_whitespace) {
            Some(i) => i,
            None if mid > 0 => mid,
            None => bb_core::text::ceil_char_boundary(text, 1),
        },
    };
    if cut == 0 || cut >= text.len() {
        out.push(text.to_owned());
        return;
    }
    hard_split(&text[..cut], max, tok, out);
    hard_split(&text[cut..], max, tok, out);
}

fn overlap_for(section: &Section, prev: &[usize], next: usize, cfg: &ChunkConfig) -> Vec<usize> {
    if section.no_overlap || cfg.overlap_tokens == 0 {
        return Vec::new();
    }
    let atoms = &section.atoms;
    let next_atom = &atoms[next];
    if next_atom.kind == AtomKind::ListItem {
        // A list that continues in a new chunk repeats its lead-in instead.
        if let (Some(li), Some(last)) = (next_atom.lead_in, prev.last()) {
            let same_list =
                atoms[*last].kind == AtomKind::ListItem && atoms[*last].lead_in == Some(li);
            if same_list && atoms[li].tokens <= cfg.overlap_tokens {
                return vec![li];
            }
        }
        return Vec::new();
    }
    let mut picked: Vec<usize> = Vec::new();
    let mut sum = 0usize;
    for i in prev.iter().rev().take(2) {
        let a = &atoms[*i];
        if a.kind != AtomKind::Sentence || sum + a.tokens > cfg.overlap_tokens {
            break;
        }
        sum += a.tokens;
        picked.push(*i);
    }
    if sum + next_atom.tokens > cfg.target_tokens {
        return Vec::new();
    }
    picked.reverse();
    picked
}

fn pack(section: &Section, cfg: &ChunkConfig, tok: &dyn TokenCounter) -> Vec<Proto> {
    let mut out: Vec<Proto> = Vec::new();
    let mut cur = Proto::default();
    for (i, atom) in section.atoms.iter().enumerate() {
        if atom.tokens > cfg.max_tokens {
            if cur.atoms.len() > cur.overlap {
                out.push(std::mem::take(&mut cur));
            } else {
                cur = Proto::default();
            }
            let mut pieces: Vec<String> = Vec::new();
            hard_split(&atom.text, cfg.max_tokens, tok, &mut pieces);
            for p in pieces {
                let tokens = tok.count(&p);
                out.push(Proto {
                    atoms: Vec::new(),
                    overlap: 0,
                    own_tokens: tokens,
                    total_tokens: tokens,
                    raw: Some(p),
                });
            }
            continue;
        }
        let has_own = cur.atoms.len() > cur.overlap;
        let over_target = cur.total_tokens + atom.tokens > cfg.target_tokens;
        let glued = atom.glue && cur.total_tokens + atom.tokens <= cfg.max_tokens;
        if has_own && over_target && !glued {
            let done = std::mem::take(&mut cur);
            let overlap = overlap_for(section, &done.atoms, i, cfg);
            out.push(done);
            cur.total_tokens = overlap.iter().map(|o| section.atoms[*o].tokens).sum();
            cur.overlap = overlap.len();
            cur.atoms = overlap;
        }
        cur.atoms.push(i);
        cur.own_tokens += atom.tokens;
        cur.total_tokens += atom.tokens;
    }
    if cur.atoms.len() > cur.overlap {
        out.push(cur);
    }
    // A small tail joins the chunk before it.
    if out.len() >= 2 {
        let n = out.len();
        let (head, tail) = out.split_at_mut(n - 1);
        let (prev, last) = (&mut head[n - 2], &tail[0]);
        if last.raw.is_none()
            && prev.raw.is_none()
            && last.own_tokens < cfg.min_tokens
            && prev.total_tokens + last.own_tokens <= cfg.max_tokens
        {
            prev.atoms.extend_from_slice(&last.atoms[last.overlap..]);
            prev.own_tokens += last.own_tokens;
            prev.total_tokens += last.own_tokens;
            out.pop();
        }
    }
    out
}

fn build(section: &Section, proto: &Proto, sole: bool) -> Built {
    let mut text = String::new();
    let mut links: Vec<ChunkLink> = Vec::new();
    let mut overlap_bytes = 0usize;
    if let Some(raw) = &proto.raw {
        text.push_str(raw);
    }
    for (k, idx) in proto.atoms.iter().enumerate() {
        let a = &section.atoms[*idx];
        if k > 0 {
            // The overlap ends in a sentence; what follows starts a new thought only if its block did.
            text.push_str(if k == proto.overlap && a.sep == "\n\n" {
                "\n\n"
            } else if k == proto.overlap {
                " "
            } else {
                a.sep
            });
        }
        if k == proto.overlap {
            overlap_bytes = text.len();
        }
        let base = text.len();
        text.push_str(&a.text);
        for l in &a.links {
            links.push(ChunkLink {
                start: base + l.start,
                end: base + l.end,
                href: l.href.clone(),
            });
        }
    }
    Built {
        path: section.path.clone(),
        level: section.level,
        text,
        links,
        tokens: proto.total_tokens,
        overlap_bytes,
        sole,
        no_overlap: section.no_overlap,
        inlined_heading: false,
    }
}

fn inline_heading(b: &mut Built) {
    if b.inlined_heading {
        return;
    }
    if let Some(h) = b.path.last() {
        let prefix = format!("{h}\n");
        for l in &mut b.links {
            l.start += prefix.len();
            l.end += prefix.len();
        }
        if b.overlap_bytes > 0 {
            b.overlap_bytes += prefix.len();
        }
        b.text.insert_str(0, &prefix);
    }
    b.inlined_heading = true;
}

/// Packs small sibling sections (same parent, below `h2`) into one chunk.
fn pack_siblings(built: Vec<Built>, cfg: &ChunkConfig, tok: &dyn TokenCounter) -> Vec<Built> {
    let mut out: Vec<Built> = Vec::with_capacity(built.len());
    for mut b in built {
        let can_merge = out.last().is_some_and(|p| {
            b.sole
                && p.sole
                && !b.no_overlap
                && !p.no_overlap
                && b.level >= 3
                && p.level >= 3
                && !b.path.is_empty()
                && (p.inlined_heading || !p.path.is_empty())
                && parent_of(p) == &b.path[..b.path.len() - 1]
                && (b.tokens < cfg.min_tokens || p.tokens < cfg.min_tokens)
                && p.tokens + b.tokens + 16 <= cfg.target_tokens
        });
        if !can_merge {
            out.push(b);
            continue;
        }
        if let Some(p) = out.last_mut() {
            if !p.inlined_heading {
                inline_heading(p);
                p.path.pop();
            }
            inline_heading(&mut b);
            let base = p.text.len() + 2;
            p.text.push_str("\n\n");
            p.text.push_str(&b.text);
            for l in b.links {
                p.links.push(ChunkLink {
                    start: base + l.start,
                    end: base + l.end,
                    href: l.href,
                });
            }
            p.tokens = tok.count(&p.text);
        }
    }
    out
}

/// Parent path of a built chunk: its own path once sibling headings have
/// been inlined, the path minus the last heading before.
fn parent_of(b: &Built) -> &[String] {
    if b.inlined_heading {
        &b.path
    } else {
        &b.path[..b.path.len().saturating_sub(1)]
    }
}

/// Chunks a normalised document.
#[must_use]
pub fn chunk_document(doc: &Normalized, cfg: &ChunkConfig, tok: &dyn TokenCounter) -> ChunkOutput {
    let (sections, profile, mut truncated) = build_sections(doc, cfg, tok);
    let mut built: Vec<Built> = Vec::new();

    if !profile.is_empty() {
        let section = Section {
            path: vec![PROFILE_HEADING.to_owned()],
            level: 1,
            atoms: profile,
            no_overlap: true,
        };
        for proto in pack(&section, cfg, tok) {
            built.push(build(&section, &proto, false));
        }
    }
    let mut body: Vec<Built> = Vec::new();
    for section in &sections {
        let protos = pack(section, cfg, tok);
        let sole = protos.len() == 1;
        for proto in &protos {
            body.push(build(section, proto, sole));
        }
    }
    built.extend(pack_siblings(body, cfg, tok));

    let mut chunks: Vec<Chunk> = Vec::with_capacity(built.len());
    for b in built {
        if b.text.trim().is_empty() {
            continue;
        }
        let path = heading_path(&b.path);
        let tokens = tok.count(&b.text);
        if tokens <= cfg.max_tokens {
            chunks.push(Chunk {
                heading_path: path,
                text: b.text,
                token_count: tokens,
                links: b.links,
                overlap_bytes: b.overlap_bytes,
            });
            continue;
        }
        // The per-atom counts under-estimated: split once more. Link ranges
        // do not survive a hard split.
        let mut pieces: Vec<String> = Vec::new();
        hard_split(&b.text, cfg.max_tokens, tok, &mut pieces);
        for p in pieces {
            let token_count = tok.count(&p);
            chunks.push(Chunk {
                heading_path: path.clone(),
                text: p,
                token_count,
                links: Vec::new(),
                overlap_bytes: 0,
            });
        }
    }
    if cfg.max_chunks_per_doc > 0 && chunks.len() > cfg.max_chunks_per_doc {
        chunks.truncate(cfg.max_chunks_per_doc);
        truncated = true;
    }
    ChunkOutput { chunks, truncated }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::HeuristicCounter;

    fn cfg() -> ChunkConfig {
        ChunkConfig {
            target_tokens: 60,
            max_tokens: 80,
            min_tokens: 10,
            overlap_tokens: 20,
            ..ChunkConfig::default()
        }
    }

    fn block(kind: BlockKind, text: &str) -> CleanBlock {
        CleanBlock {
            kind,
            text: text.to_owned(),
            heading_level: None,
            label: None,
            rows: None,
            links: Vec::new(),
            from_html: false,
        }
    }

    fn heading(level: u8, text: &str) -> CleanBlock {
        CleanBlock {
            heading_level: Some(level),
            ..block(BlockKind::Heading, text)
        }
    }

    fn doc(blocks: Vec<CleanBlock>) -> Normalized {
        Normalized {
            title: None,
            blocks,
            chars: 0,
            dropped: 0,
        }
    }

    fn long_paragraph(n: usize) -> String {
        (0..n)
            .map(|i| format!("Sentence number {i} tells a short story about a band."))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn respects_max_and_keeps_every_sentence() {
        let c = cfg();
        let text = long_paragraph(40);
        let out = chunk_document(
            &doc(vec![
                heading(2, "History"),
                block(BlockKind::Paragraph, &text),
            ]),
            &c,
            &HeuristicCounter,
        );
        assert!(out.chunks.len() > 3);
        for ch in &out.chunks {
            assert!(
                ch.token_count <= c.max_tokens,
                "chunk of {} tokens",
                ch.token_count
            );
            assert_eq!(ch.heading_path.as_deref(), Some("History"));
            assert!(ch.text.is_char_boundary(ch.overlap_bytes));
        }
        let own: String = out
            .chunks
            .iter()
            .map(|ch| ch.text[ch.overlap_bytes..].to_owned())
            .collect::<Vec<_>>()
            .join(" ");
        for i in 0..40 {
            assert!(
                own.contains(&format!("Sentence number {i} tells")),
                "sentence {i} lost"
            );
        }
        // Later chunks repeat the end of their predecessor.
        assert!(out.chunks[1].overlap_bytes > 0);
        let prefix = out.chunks[1].text[..out.chunks[1].overlap_bytes].trim();
        assert!(out.chunks[0].text.ends_with(prefix));
    }

    #[test]
    fn sections_do_not_mix_and_fields_form_a_profile() {
        let c = cfg();
        let mut country = block(BlockKind::Field, "Norway");
        country.label = Some("Country".to_owned());
        let out = chunk_document(
            &doc(vec![
                country,
                heading(1, "Band"),
                heading(2, "History"),
                block(BlockKind::Paragraph, &long_paragraph(6)),
                heading(2, "Controversy"),
                block(BlockKind::Paragraph, &long_paragraph(6)),
            ]),
            &c,
            &HeuristicCounter,
        );
        assert_eq!(out.chunks[0].heading_path.as_deref(), Some(PROFILE_HEADING));
        assert_eq!(out.chunks[0].text, "Country: Norway");
        let paths: Vec<&str> = out
            .chunks
            .iter()
            .filter_map(|ch| ch.heading_path.as_deref())
            .collect();
        assert!(paths.contains(&"Band > History"));
        assert!(paths.contains(&"Band > Controversy"));
        // No overlap across a section boundary.
        let first_controversy = out
            .chunks
            .iter()
            .find(|ch| ch.heading_path.as_deref() == Some("Band > Controversy"));
        assert_eq!(first_controversy.map(|ch| ch.overlap_bytes), Some(0));
    }

    #[test]
    fn tables_are_linearised_with_headers() {
        let c = cfg();
        let mut t = block(BlockKind::Table, "");
        t.rows = Some(vec![
            vec!["Year".to_owned(), "Title".to_owned()],
            vec!["1994".to_owned(), "Debut".to_owned()],
            vec!["1996".to_owned(), "Second".to_owned()],
        ]);
        let out = chunk_document(&doc(vec![t]), &c, &HeuristicCounter);
        assert_eq!(out.chunks.len(), 1);
        assert_eq!(
            out.chunks[0].text,
            "Year: 1994; Title: Debut\nYear: 1996; Title: Second"
        );
    }

    #[test]
    fn oversized_atoms_are_split_and_links_carry_over() {
        let c = cfg();
        let giant = "word ".repeat(400);
        let mut p = block(BlockKind::Paragraph, "See Darkthrone here.");
        p.links.push(CleanLink {
            start: 4,
            end: 14,
            href: "https://example.org/d".to_owned(),
        });
        let out = chunk_document(
            &doc(vec![
                block(BlockKind::Paragraph, giant.trim()),
                heading(2, "Links"),
                p,
            ]),
            &c,
            &HeuristicCounter,
        );
        assert!(out.chunks.iter().all(|ch| ch.token_count <= c.max_tokens));
        let linked = out
            .chunks
            .iter()
            .find(|ch| !ch.links.is_empty())
            .unwrap_or_else(|| panic!("link lost"));
        let l = &linked.links[0];
        assert_eq!(&linked.text[l.start..l.end], "Darkthrone");
    }

    #[test]
    fn chunk_cap_truncates() {
        let mut c = cfg();
        c.max_chunks_per_doc = 2;
        let out = chunk_document(
            &doc(vec![block(BlockKind::Paragraph, &long_paragraph(40))]),
            &c,
            &HeuristicCounter,
        );
        assert_eq!(out.chunks.len(), 2);
        assert!(out.truncated);
    }
}

//! Text + binary parsers and chunk-splitting helpers.
//!
//! `parse_file` dispatches to the format-specific parser by extension; each
//! parser returns `Vec<RawChunk>` with section-aware boundaries when the
//! format provides them (markdown headings, docx heading styles, csv/xlsx
//! row groups, pdf form-feed page breaks).

use std::path::Path;

use super::discovery::file_type;
use super::ingest::DocumentError;

/// Maximum chunk size in characters (~1000 tokens at 4 chars/token)
const MAX_CHUNK_CHARS: usize = 4000;

/// A parsed chunk before indexing (pre-PII-redaction)
#[derive(Debug, Clone)]
pub struct RawChunk {
    pub section_title: Option<String>,
    pub content: String,
}

/// Parse a markdown file into section-aware chunks.
/// Splits on ## headings. Content before first heading gets section_title = None.
pub fn parse_markdown(content: &str) -> Vec<RawChunk> {
    let mut chunks = Vec::new();
    let mut current_title: Option<String> = None;
    let mut current_content = String::new();

    for line in content.lines() {
        if line.starts_with("## ") || line.starts_with("# ") {
            // Flush previous chunk
            if !current_content.trim().is_empty() {
                chunks.push(RawChunk {
                    section_title: current_title.take(),
                    content: current_content.trim().to_string(),
                });
            }
            current_title = Some(line.trim_start_matches('#').trim().to_string());
            current_content = String::new();
        } else {
            current_content.push_str(line);
            current_content.push('\n');
        }
    }

    // Flush final chunk
    if !current_content.trim().is_empty() {
        chunks.push(RawChunk {
            section_title: current_title,
            content: current_content.trim().to_string(),
        });
    }

    // Sub-chunk any oversized sections
    split_oversized_chunks(chunks)
}

/// Parse a plain text file into paragraph-based chunks.
/// Splits on double newlines (blank lines).
pub fn parse_plaintext(content: &str) -> Vec<RawChunk> {
    let paragraphs: Vec<&str> = content.split("\n\n").collect();
    let mut chunks = Vec::new();
    let mut current = String::new();

    for para in paragraphs {
        let trimmed = para.trim();
        if trimmed.is_empty() {
            continue;
        }
        if current.len() + trimmed.len() > MAX_CHUNK_CHARS && !current.is_empty() {
            chunks.push(RawChunk {
                section_title: None,
                content: current.trim().to_string(),
            });
            current = String::new();
        }
        if !current.is_empty() {
            current.push_str("\n\n");
        }
        current.push_str(trimmed);
    }

    if !current.trim().is_empty() {
        chunks.push(RawChunk {
            section_title: None,
            content: current.trim().to_string(),
        });
    }

    chunks
}

/// Parse a CSV file into row-group chunks.
/// Groups ~20 rows per chunk with the header row prepended.
pub fn parse_csv(content: &str) -> Vec<RawChunk> {
    let mut lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return vec![];
    }

    let header = lines.remove(0);
    let mut chunks = Vec::new();

    for (i, group) in lines.chunks(20).enumerate() {
        let mut chunk_content = format!("{}\n", header);
        for row in group {
            chunk_content.push_str(row);
            chunk_content.push('\n');
        }
        chunks.push(RawChunk {
            section_title: Some(format!("Rows {}-{}", i * 20 + 1, i * 20 + group.len())),
            content: chunk_content.trim().to_string(),
        });
    }

    chunks
}

/// Hard-split a single chunk of text that has no paragraph breaks.
/// Tries sentence boundaries (". ") → newlines → spaces → hard char limit.
fn hard_split_chunk(content: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut remaining = content;

    while remaining.len() > MAX_CHUNK_CHARS {
        let window = &remaining[..MAX_CHUNK_CHARS];

        // Try sentence boundary (". ")
        let split_pos = window.rfind(". ").map(|p| p + 2)
            // Try newline
            .or_else(|| window.rfind('\n').map(|p| p + 1))
            // Try space
            .or_else(|| window.rfind(' ').map(|p| p + 1))
            // Hard split at limit
            .unwrap_or(MAX_CHUNK_CHARS);

        pieces.push(remaining[..split_pos].trim().to_string());
        remaining = &remaining[split_pos..];
    }

    if !remaining.trim().is_empty() {
        pieces.push(remaining.trim().to_string());
    }

    pieces
}

/// Split any chunk larger than MAX_CHUNK_CHARS at paragraph boundaries,
/// falling back to hard_split_chunk for single-paragraph content.
fn split_oversized_chunks(chunks: Vec<RawChunk>) -> Vec<RawChunk> {
    let mut result = Vec::new();
    for chunk in chunks {
        if chunk.content.len() <= MAX_CHUNK_CHARS {
            result.push(chunk);
        } else {
            // Split at paragraph boundaries within the oversized chunk
            let sub_chunks = parse_plaintext(&chunk.content);

            // If paragraph splitting didn't help (single paragraph), use hard split
            let needs_hard_split = sub_chunks.iter().any(|c| c.content.len() > MAX_CHUNK_CHARS);

            if needs_hard_split {
                let pieces = hard_split_chunk(&chunk.content);
                for (i, piece) in pieces.into_iter().enumerate() {
                    let title = if i == 0 {
                        chunk.section_title.clone()
                    } else {
                        chunk.section_title.as_ref().map(|t| format!("{} (cont.)", t))
                    };
                    result.push(RawChunk {
                        section_title: title,
                        content: piece,
                    });
                }
            } else {
                for (i, mut sub) in sub_chunks.into_iter().enumerate() {
                    if i == 0 {
                        sub.section_title = chunk.section_title.clone();
                    } else {
                        sub.section_title = chunk.section_title.as_ref().map(|t| format!("{} (cont.)", t));
                    }
                    result.push(sub);
                }
            }
        }
    }
    result
}

/// Best-effort extraction of a panic message from the payload returned by
/// `catch_unwind`. Panics can carry either `&'static str` or `String`.
fn panic_payload_to_string(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

/// Parse a PDF file. Extracts text per page, each page becomes a chunk.
///
/// The underlying `pdf-extract` crate has historically panicked on malformed PDFs
/// (encrypted object streams, malformed xref, etc.). We wrap the extraction in
/// `catch_unwind` so a poisoned file in the watched folder cannot tear down the
/// watcher thread. Note: in release builds we compile with `panic = "abort"`, so
/// the catch is effective only in debug/test builds — the bump to pdf-extract
/// 0.10 is the primary defense in release.
pub fn parse_pdf(path: &Path) -> Result<Vec<RawChunk>, DocumentError> {
    let bytes = std::fs::read(path)?;
    let file_display = path.display().to_string();

    let extract_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text_from_mem(&bytes)
    }));

    let text = match extract_result {
        Ok(Ok(text)) => text,
        Ok(Err(e)) => {
            return Err(DocumentError::Parse {
                file: file_display,
                message: format!("PDF extraction failed: {}", e),
            });
        }
        Err(panic_payload) => {
            let panic_msg = panic_payload_to_string(&panic_payload);
            return Err(DocumentError::Parse {
                file: file_display,
                message: format!("PDF extraction panicked: {}", panic_msg),
            });
        }
    };

    // pdf-extract returns all text concatenated; split on form feeds or large gaps
    // Fall back to paragraph-based chunking with page estimation
    let chunks = if text.contains('\u{0C}') {
        // Form feed characters indicate page breaks
        text.split('\u{0C}')
            .enumerate()
            .filter(|(_, page)| !page.trim().is_empty())
            .map(|(i, page)| RawChunk {
                section_title: Some(format!("Page {}", i + 1)),
                content: page.trim().to_string(),
            })
            .collect()
    } else {
        // No page breaks detected — use paragraph chunking
        parse_plaintext(&text)
    };

    Ok(split_oversized_chunks(chunks))
}

/// Upper bound on the decompressed size of any docx part we read. A docx is a
/// zip container, so a small file can declare an enormous payload; reading
/// stops here instead of exhausting memory on the watcher thread.
const MAX_DOCX_XML_BYTES: u64 = 64 * 1024 * 1024;

/// One top-level paragraph of a docx body: its text and paragraph style id.
struct DocxParagraph {
    text: String,
    style: Option<String>,
}

/// Upper bound on element nesting in the document XML. Real documents stay
/// far below this; a crafted file should fail fast rather than grow the
/// element stack without limit.
const MAX_DOCX_XML_DEPTH: usize = 256;

/// Read one zip entry as UTF-8, refusing to inflate past `MAX_DOCX_XML_BYTES`.
fn read_docx_entry<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<String, String> {
    use std::io::Read;

    let entry = archive
        .by_name(name)
        .map_err(|e| format!("missing {}: {}", name, e))?;

    // Read one byte past the cap so an oversized entry is detected regardless
    // of the size the zip header declares.
    let mut xml = String::new();
    entry
        .take(MAX_DOCX_XML_BYTES + 1)
        .read_to_string(&mut xml)
        .map_err(|e| format!("could not read {}: {}", name, e))?;
    if xml.len() as u64 > MAX_DOCX_XML_BYTES {
        return Err(format!(
            "{} exceeds the {} MB limit",
            name,
            MAX_DOCX_XML_BYTES / (1024 * 1024)
        ));
    }
    Ok(xml)
}

/// Find the main document part named by the package relationships
/// (`_rels/.rels`). Word always writes `word/document.xml`, but the format
/// lets other producers put it elsewhere.
fn docx_main_part_from_rels(rels_xml: &str) -> Option<String> {
    use quick_xml::events::Event;

    let mut reader = quick_xml::Reader::from_str(rels_xml);
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == "Relationship" => {
                let mut rel_type = None;
                let mut target = None;
                for attr in e.attributes().flatten() {
                    let value = attr
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .ok()?
                        .into_owned();
                    match attr.key.local_name().as_ref() {
                        "Type" => rel_type = Some(value),
                        "Target" => target = Some(value),
                        _ => {}
                    }
                }
                // Matches both the transitional and strict namespaces.
                if rel_type.is_some_and(|t| t.ends_with("/officeDocument")) {
                    return target.map(|t| t.trim_start_matches('/').to_string());
                }
            }
            Event::Eof => return None,
            _ => {}
        }
    }
}

/// Read the main document XML out of the docx zip container.
fn read_docx_document_xml(bytes: &[u8]) -> Result<String, String> {
    const DEFAULT_MAIN_PART: &str = "word/document.xml";

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| format!("not a valid docx container: {}", e))?;

    let main_part = read_docx_entry(&mut archive, "_rels/.rels")
        .ok()
        .and_then(|rels| docx_main_part_from_rels(&rels))
        .unwrap_or_else(|| DEFAULT_MAIN_PART.to_string());

    read_docx_entry(&mut archive, &main_part)
}

/// Extract body paragraphs from WordprocessingML.
///
/// The scope deliberately matches what the previous docx-rs based reader
/// indexed, so existing document libraries re-chunk the same way:
///
/// - Paragraphs inside tables (`w:tbl`) and block-level content controls
///   (`w:sdt`) are skipped.
/// - Within a paragraph, every run (`w:r`) counts, including runs nested in
///   wrappers such as simple fields (`w:fldSimple`), smart tags and inline
///   content controls. Runs inside hyperlinks and tracked-change wrappers
///   (`w:ins`, `w:del`, `w:moveFrom`, `w:moveTo`) are skipped.
/// - Within a run, only `w:t` text counts. Field instructions, deleted text,
///   drawings/text boxes and legacy VML content are skipped.
/// - The style comes from `w:pPr/w:pStyle` directly under the paragraph.
fn extract_docx_paragraphs(xml: &str) -> Result<Vec<DocxParagraph>, String> {
    use quick_xml::events::Event;
    use quick_xml::Reader;

    /// Block-level containers whose paragraphs are not indexed.
    const SKIP_BLOCK: [&str; 2] = ["tbl", "sdt"];
    /// Paragraph children whose runs are not indexed.
    const SKIP_IN_PARAGRAPH: [&str; 5] = ["hyperlink", "ins", "del", "moveFrom", "moveTo"];
    /// Run children that never contribute text.
    const SKIP_IN_RUN: [&str; 7] = [
        "rPr",
        "instrText",
        "delText",
        "drawing",
        "pict",
        "object",
        "Fallback",
    ];

    fn style_of(e: &quick_xml::events::BytesStart<'_>) -> Option<String> {
        e.attributes().flatten().find_map(|attr| {
            if attr.key.local_name().as_ref() == "val" {
                attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                    .ok()
                    .map(|v| v.into_owned())
            } else {
                None
            }
        })
    }

    let mut reader = Reader::from_str(xml);
    // Local names of the open elements. The `*_depth` markers record the
    // stack depth at which the paragraph / pPr / run / skipped subtree opened.
    let mut stack: Vec<String> = Vec::new();
    let mut paragraphs = Vec::new();
    let mut current: Option<DocxParagraph> = None;
    let mut para_depth: Option<usize> = None;
    let mut ppr_depth: Option<usize> = None;
    let mut run_depth: Option<usize> = None;
    let mut skip_depth: Option<usize> = None;

    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) => {
                let name = e.local_name().as_ref().to_string();
                stack.push(name);
                let depth = stack.len();
                if depth > MAX_DOCX_XML_DEPTH {
                    return Err(format!(
                        "XML nesting exceeds {} levels",
                        MAX_DOCX_XML_DEPTH
                    ));
                }
                let name = stack[depth - 1].as_str();

                if skip_depth.is_some() {
                    // Inside a skipped subtree: only track nesting.
                } else if let Some(p_depth) = para_depth {
                    if run_depth.is_some() {
                        if SKIP_IN_RUN.contains(&name) {
                            skip_depth = Some(depth);
                        }
                    } else if let Some(pp_depth) = ppr_depth {
                        if name == "pStyle" && depth == pp_depth + 1 {
                            if let Some(para) = current.as_mut() {
                                para.style = style_of(&e);
                            }
                        }
                    } else if name == "r" {
                        run_depth = Some(depth);
                    } else if name == "pPr" && depth == p_depth + 1 {
                        ppr_depth = Some(depth);
                    } else if name == "pPr" || SKIP_IN_PARAGRAPH.contains(&name) {
                        skip_depth = Some(depth);
                    }
                } else if name == "p" {
                    para_depth = Some(depth);
                    current = Some(DocxParagraph {
                        text: String::new(),
                        style: None,
                    });
                } else if SKIP_BLOCK.contains(&name) {
                    skip_depth = Some(depth);
                }
            }
            Event::Empty(e) => {
                // Self-closing elements never enter the stack. The only one
                // that matters is `<w:pStyle w:val="..."/>` directly in pPr.
                if skip_depth.is_none()
                    && run_depth.is_none()
                    && ppr_depth == Some(stack.len())
                    && e.local_name().as_ref() == "pStyle"
                {
                    if let Some(para) = current.as_mut() {
                        para.style = style_of(&e);
                    }
                }
            }
            Event::End(_) => {
                let depth = stack.len();
                if skip_depth == Some(depth) {
                    skip_depth = None;
                } else if run_depth == Some(depth) {
                    run_depth = None;
                } else if ppr_depth == Some(depth) {
                    ppr_depth = None;
                } else if para_depth == Some(depth) {
                    para_depth = None;
                    if let Some(para) = current.take() {
                        paragraphs.push(para);
                    }
                }
                if stack.pop().is_none() {
                    return Err("unbalanced closing tag".to_string());
                }
            }
            event @ (Event::Text(_) | Event::CData(_) | Event::GeneralRef(_)) => {
                let in_run_text = skip_depth.is_none()
                    && run_depth.is_some()
                    && stack.last().map(String::as_str) == Some("t");
                if !in_run_text {
                    continue;
                }
                let Some(para) = current.as_mut() else { continue };
                match event {
                    Event::Text(t) => para.text.push_str(&t.xml10_content()),
                    Event::CData(t) => para.text.push_str(&t.xml10_content()),
                    // quick-xml reports `&amp;` and `&#8217;` as separate
                    // events rather than unescaping them in the text event.
                    Event::GeneralRef(r) => {
                        if let Some(ch) = r.resolve_char_ref().map_err(|e| e.to_string())? {
                            para.text.push(ch);
                        } else {
                            let name = r.xml10_content();
                            let resolved = quick_xml::escape::resolve_predefined_entity(&name)
                                .ok_or_else(|| format!("unknown entity &{};", name))?;
                            para.text.push_str(resolved);
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    if !stack.is_empty() {
        return Err("unexpected end of document".to_string());
    }
    Ok(paragraphs)
}

/// Parse a .docx file. Extracts paragraph text, splits on heading styles.
///
/// Reads the zip container and WordprocessingML directly (zip + quick-xml)
/// instead of going through docx-rs, which pins a zip release with open
/// advisories. Wrapped in `catch_unwind` so a malformed file can never take
/// down the watcher thread.
pub fn parse_docx(path: &Path) -> Result<Vec<RawChunk>, DocumentError> {
    let bytes = std::fs::read(path)?;
    let file_display = path.display().to_string();

    let read_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        read_docx_document_xml(&bytes).and_then(|xml| extract_docx_paragraphs(&xml))
    }));

    let paragraphs = match read_result {
        Ok(Ok(paragraphs)) => paragraphs,
        Ok(Err(e)) => {
            return Err(DocumentError::Parse {
                file: file_display,
                message: format!("DOCX parsing failed: {}", e),
            });
        }
        Err(panic_payload) => {
            let panic_msg = panic_payload_to_string(&panic_payload);
            return Err(DocumentError::Parse {
                file: file_display,
                message: format!("DOCX parsing panicked: {}", panic_msg),
            });
        }
    };

    let mut chunks = Vec::new();
    let mut current_title: Option<String> = None;
    let mut current_content = String::new();

    for para in paragraphs {
        let trimmed = para.text.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }

        // Check if this paragraph has a heading style
        let is_heading = para
            .style
            .as_ref()
            .map_or(false, |s| s.to_lowercase().starts_with("heading"));

        if is_heading {
            // Flush current chunk
            if !current_content.trim().is_empty() {
                chunks.push(RawChunk {
                    section_title: current_title.take(),
                    content: current_content.trim().to_string(),
                });
            }
            current_title = Some(trimmed);
            current_content = String::new();
        } else {
            current_content.push_str(&trimmed);
            current_content.push('\n');
        }
    }

    // Flush final chunk
    if !current_content.trim().is_empty() {
        chunks.push(RawChunk {
            section_title: current_title,
            content: current_content.trim().to_string(),
        });
    }

    Ok(split_oversized_chunks(chunks))
}

/// Parse an .xlsx/.xls file. Each sheet becomes chunks of grouped rows.
pub fn parse_xlsx(path: &Path) -> Result<Vec<RawChunk>, DocumentError> {
    use calamine::{open_workbook_auto, Reader, Data};

    let mut workbook = open_workbook_auto(path).map_err(|e| DocumentError::Parse {
        file: path.display().to_string(),
        message: format!("Excel parsing failed: {}", e),
    })?;

    let mut chunks = Vec::new();
    let sheet_names: Vec<String> = workbook.sheet_names().to_vec();

    for sheet_name in &sheet_names {
        if let Ok(range) = workbook.worksheet_range(sheet_name) {
            let rows: Vec<Vec<String>> = range
                .rows()
                .map(|row| {
                    row.iter()
                        .map(|cell| match cell {
                            Data::String(s) => s.clone(),
                            Data::Float(f) => f.to_string(),
                            Data::Int(i) => i.to_string(),
                            Data::Bool(b) => b.to_string(),
                            _ => String::new(),
                        })
                        .collect()
                })
                .collect();

            if rows.is_empty() {
                continue;
            }

            let header = rows[0].join(",");
            let data_rows = &rows[1..];

            for (i, group) in data_rows.chunks(20).enumerate() {
                let mut content = format!("{}\n", header);
                for row in group {
                    content.push_str(&row.join(","));
                    content.push('\n');
                }
                chunks.push(RawChunk {
                    section_title: Some(format!("{} — Rows {}-{}", sheet_name, i * 20 + 1, i * 20 + group.len())),
                    content: content.trim().to_string(),
                });
            }
        }
    }

    Ok(chunks)
}

/// Dispatch to the correct parser based on file type
pub fn parse_file(path: &Path) -> Result<Vec<RawChunk>, DocumentError> {
    let ext = file_type(path);
    let content_result = || -> Result<String, DocumentError> {
        Ok(std::fs::read_to_string(path)?)
    };

    match ext.as_str() {
        "md" => Ok(parse_markdown(&content_result()?)),
        "txt" => Ok(parse_plaintext(&content_result()?)),
        "csv" => Ok(parse_csv(&content_result()?)),
        "pdf" => parse_pdf(path),
        "docx" => parse_docx(path),
        "xlsx" | "xls" => parse_xlsx(path),
        _ => Err(DocumentError::Parse {
            file: path.display().to_string(),
            message: format!("Unsupported file type: {}", ext),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn test_parse_markdown_sections() {
        let md = "# Intro\nWelcome to the handbook.\n\n## Leave Policies\nWe offer PTO.\n\n## Benefits\nHealth insurance available.";
        let chunks = parse_markdown(md);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].section_title.as_deref(), Some("Intro"));
        assert!(chunks[0].content.contains("Welcome"));
        assert_eq!(chunks[1].section_title.as_deref(), Some("Leave Policies"));
        assert_eq!(chunks[2].section_title.as_deref(), Some("Benefits"));
    }

    #[test]
    fn test_parse_markdown_no_headings() {
        let md = "Just plain text\nwith multiple lines\nand no headings.";
        let chunks = parse_markdown(md);
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].section_title.is_none());
    }

    #[test]
    fn test_parse_plaintext_paragraphs() {
        let text = "First paragraph.\n\nSecond paragraph.\n\nThird paragraph.";
        let chunks = parse_plaintext(text);
        assert_eq!(chunks.len(), 1); // All fit in one chunk
        assert!(chunks[0].content.contains("First"));
        assert!(chunks[0].content.contains("Third"));
    }

    #[test]
    fn test_parse_csv_groups_rows() {
        let mut csv = String::from("Name,Department,Title\n");
        for i in 1..=45 {
            csv.push_str(&format!("Employee{},Engineering,Dev\n", i));
        }
        let chunks = parse_csv(&csv);
        assert_eq!(chunks.len(), 3); // 20 + 20 + 5
        assert_eq!(chunks[0].section_title.as_deref(), Some("Rows 1-20"));
        assert_eq!(chunks[2].section_title.as_deref(), Some("Rows 41-45"));
        assert!(chunks[0].content.starts_with("Name,Department,Title")); // Header prepended
    }

    #[test]
    fn test_split_oversized_chunks() {
        // Create a chunk larger than MAX_CHUNK_CHARS using paragraphs
        let paragraph = "This is a paragraph with enough content to test splitting behavior for documents.\n\n";
        let repeat_count = (MAX_CHUNK_CHARS / paragraph.len()) + 10;
        let big_content = paragraph.repeat(repeat_count);
        let chunks = vec![RawChunk {
            section_title: Some("Big Section".to_string()),
            content: big_content,
        }];
        let result = split_oversized_chunks(chunks);
        assert!(result.len() > 1);
        assert_eq!(result[0].section_title.as_deref(), Some("Big Section"));
    }

    #[test]
    fn test_parse_file_dispatches_by_extension() {
        let dir = TempDir::new().unwrap();

        let md_path = dir.path().join("test.md");
        fs::write(&md_path, "# Title\nContent here").unwrap();
        let chunks = parse_file(&md_path).unwrap();
        assert!(!chunks.is_empty());

        let txt_path = dir.path().join("test.txt");
        fs::write(&txt_path, "Some plain text content.").unwrap();
        let chunks = parse_file(&txt_path).unwrap();
        assert!(!chunks.is_empty());

        let csv_path = dir.path().join("test.csv");
        fs::write(&csv_path, "Name,Role\nAlice,Dev\nBob,PM").unwrap();
        let chunks = parse_file(&csv_path).unwrap();
        assert!(!chunks.is_empty());
    }

    // Regression coverage for #29 — malformed binary input must return an
    // `Err` instead of panicking, so the watcher thread survives a poisoned
    // file dropped into the watched folder.
    #[test]
    fn test_parse_pdf_malformed_returns_error() {
        let dir = TempDir::new().unwrap();
        let pdf_path = dir.path().join("not-really.pdf");
        // Random bytes masquerading as a PDF — no valid header, xref, or objects.
        fs::write(&pdf_path, b"\x00\x01\x02not a pdf at all\xff\xfe").unwrap();

        let result = parse_pdf(&pdf_path);
        assert!(result.is_err(), "malformed PDF must surface as Err, not panic");
        if let Err(DocumentError::Parse { file, .. }) = result {
            assert!(file.ends_with("not-really.pdf"));
        } else {
            panic!("expected DocumentError::Parse for malformed PDF");
        }
    }

    #[test]
    fn test_parse_docx_malformed_returns_error() {
        let dir = TempDir::new().unwrap();
        let docx_path = dir.path().join("fake.docx");
        // docx is a zip container; arbitrary bytes must not make the parser panic.
        fs::write(&docx_path, b"PK\x03\x04not a real docx payload").unwrap();

        let result = parse_docx(&docx_path);
        assert!(result.is_err(), "malformed DOCX must surface as Err, not panic");
        if let Err(DocumentError::Parse { file, .. }) = result {
            assert!(file.ends_with("fake.docx"));
        } else {
            panic!("expected DocumentError::Parse for malformed DOCX");
        }
    }

    /// Build a minimal docx (a zip holding `word/document.xml`) for tests.
    fn write_test_docx(path: &Path, body_xml: &str) {
        use std::io::Write;
        let file = fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        write!(
            zip,
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{}</w:body></w:document>"#,
            body_xml
        )
        .unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn test_parse_docx_splits_on_heading_styles() {
        let dir = TempDir::new().unwrap();
        let docx_path = dir.path().join("policy.docx");
        write_test_docx(
            &docx_path,
            r#"<w:p><w:r><w:t>Intro line.</w:t></w:r></w:p>
               <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>PTO Policy</w:t></w:r></w:p>
               <w:p><w:r><w:t xml:space="preserve">Employees accrue </w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>15 days</w:t></w:r><w:r><w:t> per year.</w:t></w:r></w:p>
               <w:p><w:r><w:t>Unused days roll over.</w:t></w:r></w:p>
               <w:p><w:pPr><w:pStyle w:val="heading 2"></w:pStyle></w:pPr><w:r><w:t>Sick Leave</w:t></w:r></w:p>
               <w:p><w:r><w:t>Five days.</w:t></w:r></w:p>
               <w:sectPr/>"#,
        );

        let chunks = parse_docx(&docx_path).unwrap();
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].section_title, None);
        assert_eq!(chunks[0].content, "Intro line.");
        assert_eq!(chunks[1].section_title.as_deref(), Some("PTO Policy"));
        assert_eq!(
            chunks[1].content,
            "Employees accrue 15 days per year.\nUnused days roll over."
        );
        assert_eq!(chunks[2].section_title.as_deref(), Some("Sick Leave"));
        assert_eq!(chunks[2].content, "Five days.");
    }

    #[test]
    fn test_parse_docx_unescapes_entities() {
        let dir = TempDir::new().unwrap();
        let docx_path = dir.path().join("entities.docx");
        write_test_docx(
            &docx_path,
            r#"<w:p><w:r><w:t>Pay &amp; benefits &lt;2026&gt; &#8212; it&#x2019;s here</w:t></w:r></w:p>"#,
        );

        let chunks = parse_docx(&docx_path).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(
            chunks[0].content,
            "Pay & benefits <2026> \u{2014} it\u{2019}s here"
        );
    }

    #[test]
    fn test_parse_docx_skips_content_the_old_reader_skipped() {
        // Same scope as the docx-rs reader this replaced: tables, block-level
        // content controls, hyperlinks, tracked changes, field instructions,
        // deleted text and text boxes are not indexed.
        let dir = TempDir::new().unwrap();
        let docx_path = dir.path().join("scope.docx");
        write_test_docx(
            &docx_path,
            r#"<w:tbl><w:tr><w:tc><w:p><w:r><w:t>cell text</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
               <w:sdt><w:sdtContent><w:p><w:r><w:t>control text</w:t></w:r></w:p></w:sdtContent></w:sdt>
               <w:p><w:r><w:t>Kept.</w:t></w:r><w:hyperlink><w:r><w:t>link text</w:t></w:r></w:hyperlink><w:ins><w:r><w:t>inserted</w:t></w:r></w:ins><w:del><w:r><w:delText>deleted</w:delText></w:r></w:del><w:r><w:instrText>PAGE</w:instrText></w:r><w:r><w:drawing><w:txbxContent><w:p><w:r><w:t>box text</w:t></w:r></w:p></w:txbxContent></w:drawing></w:r></w:p>"#,
        );

        let chunks = parse_docx(&docx_path).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].content, "Kept.");
    }

    #[test]
    fn test_parse_docx_includes_runs_nested_in_fields_and_wrappers() {
        // Runs inside simple fields (an auto date, a document property),
        // smart tags and inline content controls are ordinary visible text.
        let dir = TempDir::new().unwrap();
        let docx_path = dir.path().join("fields.docx");
        write_test_docx(
            &docx_path,
            r#"<w:p><w:r><w:t xml:space="preserve">Effective </w:t></w:r><w:fldSimple w:instr=" DATE \@ &quot;MMMM d, yyyy&quot; "><w:r><w:rPr><w:noProof/></w:rPr><w:t>December 10, 2026</w:t></w:r></w:fldSimple><w:r><w:t xml:space="preserve"> for </w:t></w:r><w:smartTag w:element="place"><w:r><w:t>Oakland</w:t></w:r></w:smartTag><w:r><w:t xml:space="preserve"> and </w:t></w:r><w:sdt><w:sdtContent><w:r><w:t>Austin</w:t></w:r></w:sdtContent></w:sdt><w:r><w:t>.</w:t></w:r></w:p>"#,
        );

        let chunks = parse_docx(&docx_path).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(
            chunks[0].content,
            "Effective December 10, 2026 for Oakland and Austin."
        );
    }

    #[test]
    fn test_parse_docx_ignores_previous_style_in_tracked_formatting() {
        // pPrChange records the paragraph's old properties; its pStyle must
        // not override the current one.
        let dir = TempDir::new().unwrap();
        let docx_path = dir.path().join("pprchange.docx");
        write_test_docx(
            &docx_path,
            r#"<w:p><w:pPr><w:pStyle w:val="BodyText"/><w:pPrChange><w:pPr><w:pStyle w:val="Heading1"/></w:pPr></w:pPrChange></w:pPr><w:r><w:t>Plain body.</w:t></w:r></w:p>"#,
        );

        let chunks = parse_docx(&docx_path).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].section_title, None);
        assert_eq!(chunks[0].content, "Plain body.");
    }

    #[test]
    fn test_parse_docx_follows_package_relationship_to_main_part() {
        use std::io::Write;
        let dir = TempDir::new().unwrap();
        let docx_path = dir.path().join("relocated.docx");
        let opts = zip::write::SimpleFileOptions::default();
        let mut zip = zip::ZipWriter::new(fs::File::create(&docx_path).unwrap());
        zip.start_file("_rels/.rels", opts).unwrap();
        zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="/word/document2.xml"/></Relationships>"#).unwrap();
        zip.start_file("word/document2.xml", opts).unwrap();
        zip.write_all(br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Relocated body.</w:t></w:r></w:p></w:body></w:document>"#).unwrap();
        zip.finish().unwrap();

        let chunks = parse_docx(&docx_path).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].content, "Relocated body.");
    }

    #[test]
    fn test_parse_docx_rejects_unknown_entity_and_runaway_nesting() {
        let dir = TempDir::new().unwrap();

        let entity_path = dir.path().join("entity.docx");
        write_test_docx(&entity_path, r#"<w:p><w:r><w:t>a&bogus;b</w:t></w:r></w:p>"#);
        match parse_docx(&entity_path) {
            Err(DocumentError::Parse { message, .. }) => {
                assert!(message.contains("unknown entity"), "got: {}", message)
            }
            other => panic!("expected parse error, got {:?}", other.map(|c| c.len())),
        }

        let deep_path = dir.path().join("deep.docx");
        let depth = MAX_DOCX_XML_DEPTH + 10;
        let body = format!("{}{}", "<w:x>".repeat(depth), "</w:x>".repeat(depth));
        write_test_docx(&deep_path, &body);
        match parse_docx(&deep_path) {
            Err(DocumentError::Parse { message, .. }) => {
                assert!(message.contains("nesting"), "got: {}", message)
            }
            other => panic!("expected parse error, got {:?}", other.map(|c| c.len())),
        }
    }

    #[test]
    fn test_parse_docx_without_document_xml_returns_error() {
        use std::io::Write;
        let dir = TempDir::new().unwrap();
        let docx_path = dir.path().join("empty.docx");
        let mut zip = zip::ZipWriter::new(fs::File::create(&docx_path).unwrap());
        zip.start_file("other.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"<a/>").unwrap();
        zip.finish().unwrap();

        match parse_docx(&docx_path) {
            Err(DocumentError::Parse { message, .. }) => {
                assert!(message.contains("word/document.xml"), "got: {}", message)
            }
            other => panic!("expected DocumentError::Parse, got {:?}", other.map(|c| c.len())),
        }
    }

    #[test]
    fn test_parse_docx_truncated_xml_returns_error() {
        let dir = TempDir::new().unwrap();
        let docx_path = dir.path().join("truncated.docx");
        // write_test_docx closes body/document, so leave a paragraph open instead.
        write_test_docx(&docx_path, r#"<w:p><w:r><w:t>never closed"#);

        assert!(matches!(
            parse_docx(&docx_path),
            Err(DocumentError::Parse { .. })
        ));
    }

    #[test]
    fn test_hard_split_chunk_at_sentence() {
        // Build a long string with sentence boundaries
        let sentence = "This is a test sentence with enough words to fill some space. ";
        let repeat_count = (MAX_CHUNK_CHARS / sentence.len()) + 5;
        let big = sentence.repeat(repeat_count);
        assert!(big.len() > MAX_CHUNK_CHARS);

        let pieces = hard_split_chunk(&big);
        assert!(pieces.len() > 1, "Should split into multiple pieces");
        for piece in &pieces {
            assert!(piece.len() <= MAX_CHUNK_CHARS, "Each piece should fit within limit");
        }
        // Verify content is preserved (no data loss)
        let rejoined: String = pieces.join(" ");
        // The original sentences should all be present
        assert!(rejoined.contains("This is a test sentence"));
    }

    #[test]
    fn test_hard_split_chunk_no_boundaries() {
        // A long string with no sentence boundaries, newlines, or spaces
        let big = "x".repeat(MAX_CHUNK_CHARS * 2 + 100);
        let pieces = hard_split_chunk(&big);
        assert!(pieces.len() >= 2, "Should still split via hard char limit");
        for piece in &pieces {
            assert!(piece.len() <= MAX_CHUNK_CHARS, "Each piece must be within limit");
        }
    }

    #[test]
    fn test_split_oversized_single_paragraph() {
        // A single oversized "paragraph" with no blank lines — only sentence boundaries
        let sentence = "This is a sentence in a very long document without paragraph breaks. ";
        let repeat_count = (MAX_CHUNK_CHARS / sentence.len()) + 5;
        let big_content = sentence.repeat(repeat_count);
        assert!(big_content.len() > MAX_CHUNK_CHARS);
        assert!(!big_content.contains("\n\n")); // No paragraph breaks

        let chunks = vec![RawChunk {
            section_title: Some("Monolith".to_string()),
            content: big_content,
        }];
        let result = split_oversized_chunks(chunks);
        assert!(result.len() > 1, "Single paragraph should be hard-split");
        assert_eq!(result[0].section_title.as_deref(), Some("Monolith"));
        for chunk in &result {
            assert!(chunk.content.len() <= MAX_CHUNK_CHARS, "All chunks must fit within limit");
        }
    }
}

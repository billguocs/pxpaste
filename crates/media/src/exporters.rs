use std::fs::File;
use std::io::Write;
use std::path::Path;

use pxpaste_core::annotation::{AnnotationKind, AnnotationObject, RgbaColor};
use pxpaste_core::compositor::composite_with_annotations;
use pxpaste_core::document::RgbaImage;
use pxpaste_core::geometry::LogicalRect;
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use crate::{MediaError, MediaResult};

// ===================== M6 #3: Table Recognition Model & Exporters =====================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableCell {
    pub row: usize,
    pub col: usize,
    #[serde(default = "default_span")]
    pub row_span: usize,
    #[serde(default = "default_span")]
    pub col_span: usize,
    #[serde(default)]
    pub is_header: bool,
    pub value: String,
}

fn default_span() -> usize {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableDocument {
    pub rows: usize,
    pub cols: usize,
    pub cells: Vec<TableCell>,
}

impl TableDocument {
    pub fn cell_at(&self, r: usize, c: usize) -> Option<&TableCell> {
        self.cells
            .iter()
            .find(|cell| cell.row == r && cell.col == c)
    }

    /// RFC 4180 compliant CSV preserving commas, quotes, newlines, and leading zeros.
    pub fn to_csv(&self) -> String {
        let mut out = String::new();
        for r in 0..self.rows {
            if r > 0 {
                out.push_str("\r\n");
            }
            for c in 0..self.cols {
                if c > 0 {
                    out.push(',');
                }
                let val = self
                    .cell_at(r, c)
                    .map(|cell| cell.value.as_str())
                    .unwrap_or("");
                if val.contains(',')
                    || val.contains('"')
                    || val.contains('\n')
                    || val.contains('\r')
                {
                    out.push('"');
                    out.push_str(&val.replace('"', "\"\""));
                    out.push('"');
                } else {
                    out.push_str(val);
                }
            }
        }
        out
    }

    pub fn to_tsv(&self) -> String {
        let mut out = String::new();
        for r in 0..self.rows {
            if r > 0 {
                out.push('\n');
            }
            for c in 0..self.cols {
                if c > 0 {
                    out.push('\t');
                }
                let val = self
                    .cell_at(r, c)
                    .map(|cell| cell.value.as_str())
                    .unwrap_or("");
                out.push_str(&val.replace(['\t', '\r', '\n'], " "));
            }
        }
        out
    }

    pub fn to_html(&self) -> String {
        let mut covered = vec![vec![false; self.cols]; self.rows];
        let mut html = String::from("<table>\n");
        for r in 0..self.rows {
            html.push_str("  <tr>");
            for c in 0..self.cols {
                if covered[r][c] {
                    continue;
                }
                if let Some(cell) = self.cell_at(r, c) {
                    let rs = cell.row_span.max(1);
                    let cs = cell.col_span.max(1);
                    for cov_row in covered.iter_mut().take((r + rs).min(self.rows)).skip(r) {
                        for cell_cov in cov_row.iter_mut().take((c + cs).min(self.cols)).skip(c) {
                            *cell_cov = true;
                        }
                    }
                    let tag = if cell.is_header { "th" } else { "td" };
                    let mut attrs = String::new();
                    if rs > 1 {
                        attrs.push_str(&format!(" rowspan=\"{rs}\""));
                    }
                    if cs > 1 {
                        attrs.push_str(&format!(" colspan=\"{cs}\""));
                    }
                    html.push_str(&format!(
                        "<{tag}{attrs}>{}</{tag}>",
                        xml_escape(&cell.value)
                    ));
                } else {
                    html.push_str("<td></td>");
                }
            }
            html.push_str("</tr>\n");
        }
        html.push_str("</table>");
        html
    }

    /// Exports a valid OpenXML `.xlsx` workbook preserving `<mergeCells>` and string values
    /// (preventing spreadsheet apps from stripping leading zeros on IDs/codes).
    pub fn export_xlsx(&self, out_path: &Path) -> MediaResult<usize> {
        let file = File::create(out_path)?;
        let mut zip = ZipWriter::new(file);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

        let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#;

        let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

        let workbook = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;

        let wb_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

        let mut sheet = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
        );
        let mut merges: Vec<String> = Vec::new();
        for r in 0..self.rows {
            sheet.push_str(&format!("<row r=\"{}\">", r + 1));
            for c in 0..self.cols {
                if let Some(cell) = self.cell_at(r, c) {
                    let ref_start = format!("{}{}", col_to_excel_letters(c), r + 1);
                    sheet.push_str(&format!(
                        "<c r=\"{ref_start}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                        xml_escape(&cell.value)
                    ));
                    let rs = cell.row_span.max(1);
                    let cs = cell.col_span.max(1);
                    if rs > 1 || cs > 1 {
                        let ref_end = format!("{}{}", col_to_excel_letters(c + cs - 1), r + rs);
                        merges.push(format!("<mergeCell ref=\"{ref_start}:{ref_end}\"/>"));
                    }
                }
            }
            sheet.push_str("</row>");
        }
        sheet.push_str("</sheetData>");
        if !merges.is_empty() {
            sheet.push_str(&format!(
                "<mergeCells count=\"{}\">{}</mergeCells>",
                merges.len(),
                merges.join("")
            ));
        }
        sheet.push_str("</worksheet>");

        for (name, data) in [
            ("[Content_Types].xml", content_types),
            ("_rels/.rels", root_rels),
            ("xl/workbook.xml", workbook),
            ("xl/_rels/workbook.xml.rels", wb_rels),
            ("xl/worksheets/sheet1.xml", sheet.as_str()),
        ] {
            zip.start_file(name, opts)
                .map_err(|e| MediaError::Encode(e.to_string()))?;
            zip.write_all(data.as_bytes())?;
        }
        zip.finish()
            .map_err(|e| MediaError::Encode(e.to_string()))?;
        Ok(std::fs::metadata(out_path)?.len() as usize)
    }
}

// ===================== M6 #2: Document Recognition Model & Exporters =====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DocNode {
    Heading {
        level: u8,
        text: String,
        bounds: Option<LogicalRect>,
    },
    Paragraph {
        text: String,
        bounds: Option<LogicalRect>,
    },
    Table {
        table: TableDocument,
        bounds: Option<LogicalRect>,
    },
    Formula {
        latex: String,
        bounds: Option<LogicalRect>,
    },
    ImageRef {
        caption: String,
        file_name: String,
        bounds: Option<LogicalRect>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructuredDocument {
    pub title: String,
    pub nodes: Vec<DocNode>,
}

impl StructuredDocument {
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        for (i, node) in self.nodes.iter().enumerate() {
            if i > 0 {
                out.push_str("\n\n");
            }
            match node {
                DocNode::Heading { level, text, .. } => {
                    let hashes = "#".repeat((*level).clamp(1, 6) as usize);
                    out.push_str(&format!("{hashes} {text}"));
                }
                DocNode::Paragraph { text, .. } => out.push_str(text),
                DocNode::Formula { latex, .. } => out.push_str(&format!("$$\n{latex}\n$$")),
                DocNode::ImageRef {
                    caption, file_name, ..
                } => {
                    out.push_str(&format!("![{caption}]({file_name})"));
                }
                DocNode::Table { table, .. } => {
                    for r in 0..table.rows {
                        out.push('|');
                        for c in 0..table.cols {
                            let val = table
                                .cell_at(r, c)
                                .map(|cell| cell.value.replace('|', "\\|").replace('\n', "<br/>"))
                                .unwrap_or_default();
                            out.push_str(&format!(" {val} |"));
                        }
                        out.push('\n');
                        if r == 0 {
                            out.push('|');
                            for _ in 0..table.cols {
                                out.push_str(" --- |");
                            }
                            out.push('\n');
                        }
                    }
                }
            }
        }
        out
    }

    pub fn to_latex(&self) -> String {
        let mut out = String::from(
            "\\documentclass{article}\n\\usepackage{amsmath}\n\\usepackage{graphicx}\n\\begin{document}\n",
        );
        for node in &self.nodes {
            match node {
                DocNode::Heading { level, text, .. } => {
                    let cmd = match level {
                        1 => "\\section",
                        2 => "\\subsection",
                        _ => "\\subsubsection",
                    };
                    out.push_str(&format!("{cmd}{{{text}}}\n\n"));
                }
                DocNode::Paragraph { text, .. } => out.push_str(&format!("{text}\n\n")),
                DocNode::Formula { latex, .. } => out.push_str(&format!("\\[\n{latex}\n\\]\n\n")),
                DocNode::ImageRef {
                    caption, file_name, ..
                } => {
                    out.push_str(&format!(
                        "\\begin{{figure}}[h]\\includegraphics[width=0.8\\linewidth]{{{file_name}}}\\caption{{{caption}}}\\end{{figure}}\n\n"
                    ));
                }
                DocNode::Table { table, .. } => {
                    let cols_spec = "l".repeat(table.cols.max(1));
                    out.push_str(&format!("\\begin{{tabular}}{{{cols_spec}}}\n\\hline\n"));
                    for r in 0..table.rows {
                        let row: Vec<String> = (0..table.cols)
                            .map(|c| {
                                table
                                    .cell_at(r, c)
                                    .map(|cell| cell.value.clone())
                                    .unwrap_or_default()
                            })
                            .collect();
                        out.push_str(&row.join(" & "));
                        out.push_str(" \\\\\n");
                    }
                    out.push_str("\\hline\n\\end{tabular}\n\n");
                }
            }
        }
        out.push_str("\\end{document}\n");
        out
    }

    /// Exports a valid OpenXML `.docx` document preserving headings, paragraphs, formulas, and tables.
    pub fn export_docx(&self, out_path: &Path) -> MediaResult<usize> {
        let file = File::create(out_path)?;
        let mut zip = ZipWriter::new(file);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

        let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;

        let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

        let mut body = String::new();
        for node in &self.nodes {
            match node {
                DocNode::Heading { level, text, .. } => {
                    let sz = match level {
                        1 => 36,
                        2 => 28,
                        _ => 24,
                    };
                    body.push_str(&format!(
                        "<w:p><w:r><w:rPr><w:b/><w:sz w:val=\"{sz}\"/></w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
                        xml_escape(text)
                    ));
                }
                DocNode::Paragraph { text, .. } => {
                    body.push_str(&format!(
                        "<w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
                        xml_escape(text)
                    ));
                }
                DocNode::Formula { latex, .. } => {
                    let conv = convert_formula(latex);
                    body.push_str(&format!("<w:p>{}</w:p>", conv.word_omml));
                }
                DocNode::ImageRef {
                    caption, file_name, ..
                } => {
                    body.push_str(&format!(
                        "<w:p><w:r><w:t xml:space=\"preserve\">[Image: {} ({})]</w:t></w:r></w:p>",
                        xml_escape(caption),
                        xml_escape(file_name)
                    ));
                }
                DocNode::Table { table, .. } => {
                    body.push_str("<w:tbl>");
                    for r in 0..table.rows {
                        body.push_str("<w:tr>");
                        for c in 0..table.cols {
                            let val = table
                                .cell_at(r, c)
                                .map(|cell| cell.value.as_str())
                                .unwrap_or("");
                            body.push_str(&format!(
                                "<w:tc><w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p></w:tc>",
                                xml_escape(val)
                            ));
                        }
                        body.push_str("</w:tr>");
                    }
                    body.push_str("</w:tbl>");
                }
            }
        }

        let doc_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body>{body}</w:body></w:document>"#
        );

        for (name, data) in [
            ("[Content_Types].xml", content_types),
            ("_rels/.rels", rels),
            ("word/document.xml", doc_xml.as_str()),
        ] {
            zip.start_file(name, opts)
                .map_err(|e| MediaError::Encode(e.to_string()))?;
            zip.write_all(data.as_bytes())?;
        }
        zip.finish()
            .map_err(|e| MediaError::Encode(e.to_string()))?;
        Ok(std::fs::metadata(out_path)?.len() as usize)
    }
}

// ===================== M6 #4: Formula Multi-Format Converter =====================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormulaConversions {
    pub latex: String,
    pub mathml: String,
    pub typst: String,
    pub asciimath: String,
    /// Word Office Math Markup Language (OMML) allowing direct editable paste into Microsoft Word.
    pub word_omml: String,
    pub warnings: Vec<String>,
}

/// Converts editable LaTeX formula source into MathML, Typst, AsciiMath, and Word OMML,
/// reporting any unrecognized LaTeX control sequences explicitly in `warnings`.
pub fn convert_formula(latex: &str) -> FormulaConversions {
    let trimmed = latex.trim().to_string();
    let mut warnings = Vec::new();

    // Detect potentially unsupported custom macros
    for token in trimmed.split(|c: char| !c.is_ascii_alphabetic() && c != '\\') {
        if let Some(cmd) = token.strip_prefix('\\') {
            let supported = matches!(
                cmd,
                "" | "frac"
                    | "sqrt"
                    | "sum"
                    | "int"
                    | "prod"
                    | "lim"
                    | "alpha"
                    | "beta"
                    | "gamma"
                    | "delta"
                    | "theta"
                    | "lambda"
                    | "pi"
                    | "sigma"
                    | "omega"
                    | "infty"
                    | "pm"
                    | "times"
                    | "cdot"
                    | "leq"
                    | "geq"
                    | "neq"
                    | "approx"
                    | "left"
                    | "right"
                    | "begin"
                    | "end"
                    | "text"
                    | "sin"
                    | "cos"
                    | "tan"
                    | "log"
                    | "ln"
            );
            if !supported {
                let msg = format!("Macro \\{cmd} preserved literally (verify in target editor)");
                if !warnings.contains(&msg) {
                    warnings.push(msg);
                }
            }
        }
    }

    let mathml = latex_to_mathml(&trimmed);
    let typst = latex_to_typst(&trimmed);
    let asciimath = latex_to_asciimath(&trimmed);
    let word_omml = latex_to_omml(&trimmed);

    FormulaConversions {
        latex: trimmed,
        mathml,
        typst,
        asciimath,
        word_omml,
        warnings,
    }
}

fn replace_common_symbols(input: &str) -> String {
    input
        .replace("\\alpha", "α")
        .replace("\\beta", "β")
        .replace("\\gamma", "γ")
        .replace("\\delta", "δ")
        .replace("\\theta", "θ")
        .replace("\\lambda", "λ")
        .replace("\\pi", "π")
        .replace("\\sigma", "σ")
        .replace("\\omega", "ω")
        .replace("\\infty", "∞")
        .replace("\\pm", "±")
        .replace("\\times", "×")
        .replace("\\cdot", "·")
        .replace("\\leq", "≤")
        .replace("\\geq", "≥")
        .replace("\\neq", "≠")
        .replace("\\approx", "≈")
        .replace("\\sum", "∑")
        .replace("\\int", "∫")
        .replace("\\left", "")
        .replace("\\right", "")
}

fn parse_braced_arg(s: &str, start: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(start) != Some(&b'{') {
        return None;
    }
    let mut depth = 0i32;
    let mut idx = start;
    while idx < bytes.len() {
        match bytes[idx] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((s[start + 1..idx].to_string(), idx + 1));
                }
            }
            _ => {}
        }
        idx += 1;
    }
    None
}

fn latex_to_mathml(latex: &str) -> String {
    format!(
        "<math xmlns=\"http://www.w3.org/1998/Math/MathML\"><mrow>{}</mrow></math>",
        latex_to_mathml_nodes(latex)
    )
}

fn latex_to_mathml_nodes(latex: &str) -> String {
    let mut inner = String::new();
    let mut i = 0;
    while i < latex.len() {
        if latex[i..].starts_with("\\frac{") {
            if let Some((num, next1)) = parse_braced_arg(latex, i + 5) {
                if let Some((den, next2)) = parse_braced_arg(latex, next1) {
                    inner.push_str(&format!(
                        "<mfrac><mrow>{}</mrow><mrow>{}</mrow></mfrac>",
                        latex_to_mathml_nodes(&num),
                        latex_to_mathml_nodes(&den)
                    ));
                    i = next2;
                    continue;
                }
            }
        }
        if latex[i..].starts_with("\\sqrt{") {
            if let Some((arg, next)) = parse_braced_arg(latex, i + 5) {
                inner.push_str(&format!("<msqrt>{}</msqrt>", latex_to_mathml_nodes(&arg)));
                i = next;
                continue;
            }
        }
        let ch = latex[i..].chars().next().unwrap();
        let next = i + ch.len_utf8();
        inner.push_str(&format!(
            "<mi>{}</mi>",
            xml_escape(&replace_common_symbols(&latex[i..next]))
        ));
        i = next;
    }
    inner
}

fn latex_to_omml(latex: &str) -> String {
    format!(
        "<m:oMath xmlns:m=\"http://schemas.openxmlformats.org/officeDocument/2006/math\">{}</m:oMath>",
        latex_to_omml_nodes(latex)
    )
}

fn latex_to_omml_nodes(latex: &str) -> String {
    let mut inner = String::new();
    let mut i = 0;
    while i < latex.len() {
        if latex[i..].starts_with("\\frac{") {
            if let Some((num, next1)) = parse_braced_arg(latex, i + 5) {
                if let Some((den, next2)) = parse_braced_arg(latex, next1) {
                    inner.push_str(&format!(
                        "<m:f><m:num>{}</m:num><m:den>{}</m:den></m:f>",
                        latex_to_omml_nodes(&num),
                        latex_to_omml_nodes(&den)
                    ));
                    i = next2;
                    continue;
                }
            }
        }
        if latex[i..].starts_with("\\sqrt{") {
            if let Some((arg, next)) = parse_braced_arg(latex, i + 5) {
                inner.push_str(&format!(
                    "<m:rad><m:e>{}</m:e></m:rad>",
                    latex_to_omml_nodes(&arg)
                ));
                i = next;
                continue;
            }
        }
        let ch = latex[i..].chars().next().unwrap();
        let next = i + ch.len_utf8();
        let sym = replace_common_symbols(&latex[i..next]);
        inner.push_str(&format!("<m:r><m:t>{}</m:t></m:r>", xml_escape(&sym)));
        i = next;
    }
    inner
}

fn latex_to_typst(latex: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < latex.len() {
        if latex[i..].starts_with("\\frac{") {
            if let Some((num, next1)) = parse_braced_arg(latex, i + 5) {
                if let Some((den, next2)) = parse_braced_arg(latex, next1) {
                    out.push_str(&format!(
                        "(({}) / ({}))",
                        latex_to_typst(&num),
                        latex_to_typst(&den)
                    ));
                    i = next2;
                    continue;
                }
            }
        }
        if latex[i..].starts_with("\\sqrt{") {
            if let Some((arg, next)) = parse_braced_arg(latex, i + 5) {
                out.push_str(&format!("sqrt({})", latex_to_typst(&arg)));
                i = next;
                continue;
            }
        }
        let ch = latex[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out.replace("\\alpha", "alpha")
        .replace("\\beta", "beta")
        .replace("\\pi", "pi")
        .replace("\\sum", "sum")
        .replace("\\int", "integral")
        .replace("\\cdot", "dot")
        .replace("\\times", "times")
        .replace("\\leq", "<=")
        .replace("\\geq", ">=")
        .replace("\\neq", "!=")
}

fn latex_to_asciimath(latex: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < latex.len() {
        if latex[i..].starts_with("\\frac{") {
            if let Some((num, next1)) = parse_braced_arg(latex, i + 5) {
                if let Some((den, next2)) = parse_braced_arg(latex, next1) {
                    out.push_str(&format!(
                        "({})/({})",
                        latex_to_asciimath(&num),
                        latex_to_asciimath(&den)
                    ));
                    i = next2;
                    continue;
                }
            }
        }
        if latex[i..].starts_with("\\sqrt{") {
            if let Some((arg, next)) = parse_braced_arg(latex, i + 5) {
                out.push_str(&format!("sqrt({})", latex_to_asciimath(&arg)));
                i = next;
                continue;
            }
        }
        let ch = latex[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out.replace("\\cdot", "*")
        .replace("\\times", "xx")
        .replace("\\leq", "<=")
        .replace("\\geq", ">=")
        .replace("\\neq", "!=")
        .replace('\\', "")
}

// ===================== M6 #1: Image & Text Translation Backfill =====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranslationBlock {
    pub id: String,
    pub bounds: LogicalRect,
    pub source_text: String,
    pub translated_text: String,
    #[serde(default)]
    pub is_rtl: bool,
    #[serde(default)]
    pub overflow_warning: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranslationDocument {
    pub source_lang: String,
    pub target_lang: String,
    pub blocks: Vec<TranslationBlock>,
}

/// Renders translated text blocks back onto the source image in-place, wrapping inside each
/// block's bounding rectangle and flagging `overflow_warning` when translated text exceeds height.
pub fn render_translation_backfill(source: &RgbaImage, doc: &mut TranslationDocument) -> RgbaImage {
    let mut overlays = Vec::new();
    for block in &mut doc.blocks {
        let b = block.bounds;
        if b.width < 4.0 || b.height < 4.0 {
            continue;
        }
        // Sample background color at top-left border pixel
        let bg = source
            .get_pixel(
                (b.x.round().max(0.0) as u32).min(source.width.saturating_sub(1)),
                (b.y.round().max(0.0) as u32).min(source.height.saturating_sub(1)),
            )
            .unwrap_or([255, 255, 255, 255]);
        let luma = 0.299 * bg[0] as f32 + 0.587 * bg[1] as f32 + 0.114 * bg[2] as f32;
        let fg = if luma > 128.0 {
            RgbaColor::rgb(15, 23, 42)
        } else {
            RgbaColor::rgb(248, 250, 252)
        };

        overlays.push(AnnotationObject::new(
            RgbaColor::new(bg[0], bg[1], bg[2], 245),
            1.0,
            1.0,
            AnnotationKind::Rect {
                x: b.x,
                y: b.y,
                width: b.width,
                height: b.height,
                filled: true,
            },
        ));

        let font_size = (b.height * 0.62).clamp(11.0, 26.0);
        let chars_per_line = (b.width / (font_size * 0.6)).floor().max(1.0) as usize;
        let wrapped = wrap_text_for_box(&block.translated_text, chars_per_line, block.is_rtl);
        let line_count = wrapped.lines().count().max(1);
        block.overflow_warning = (line_count as f64 * font_size * 1.25) > b.height * 1.15;

        overlays.push(AnnotationObject::new(
            fg,
            1.0,
            1.0,
            AnnotationKind::Text {
                x: b.x + 2.0,
                y: b.y + 1.0,
                content: wrapped,
                font_size,
            },
        ));
    }

    composite_with_annotations(source, &overlays)
}

fn wrap_text_for_box(text: &str, max_chars: usize, is_rtl: bool) -> String {
    let mut lines = Vec::new();
    for raw_line in text.lines() {
        let chars: Vec<char> = raw_line.chars().collect();
        if chars.is_empty() {
            lines.push(String::new());
            continue;
        }
        for chunk in chars.chunks(max_chars.max(1)) {
            let mut s: String = chunk.iter().collect();
            if is_rtl {
                s = s.chars().rev().collect();
            }
            lines.push(s);
        }
    }
    lines.join("\n")
}

fn col_to_excel_letters(mut col: usize) -> String {
    let mut letters = Vec::new();
    loop {
        letters.push((b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    letters.into_iter().rev().collect()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_csv_html_and_xlsx_preserve_merges_quotes_and_leading_zeros() {
        let table = TableDocument {
            rows: 2,
            cols: 2,
            cells: vec![
                TableCell {
                    row: 0,
                    col: 0,
                    row_span: 1,
                    col_span: 2,
                    is_header: true,
                    value: "Header, \"Merged\"".into(),
                },
                TableCell {
                    row: 1,
                    col: 0,
                    row_span: 1,
                    col_span: 1,
                    is_header: false,
                    value: "00123".into(),
                },
                TableCell {
                    row: 1,
                    col: 1,
                    row_span: 1,
                    col_span: 1,
                    is_header: false,
                    value: "Line1\nLine2".into(),
                },
            ],
        };

        let csv = table.to_csv();
        assert!(csv.contains("\"Header, \"\"Merged\"\"\""));
        assert!(csv.contains("00123,\"Line1\nLine2\""));
        assert!(table.to_html().contains("colspan=\"2\""));

        let path = std::env::temp_dir().join(format!("pxpaste_tbl_{}.xlsx", uuid::Uuid::new_v4()));
        let sz = table.export_xlsx(&path).unwrap();
        assert!(sz > 200);
        // Verify zip contains mergeCells and leading zero string
        let f = File::open(&path).unwrap();
        let mut archive = zip::ZipArchive::new(f).unwrap();
        let mut sheet_xml = String::new();
        std::io::Read::read_to_string(
            &mut archive.by_name("xl/worksheets/sheet1.xml").unwrap(),
            &mut sheet_xml,
        )
        .unwrap();
        assert!(sheet_xml.contains("<mergeCell ref=\"A1:B1\"/>"));
        assert!(sheet_xml.contains("00123"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn formula_converter_produces_editable_word_omml_and_warns_on_unknown_macros() {
        let conv = convert_formula(r"\frac{a+b}{\sqrt{c}} + \customop");
        assert!(conv.word_omml.contains("<m:f><m:num>"));
        assert!(conv.word_omml.contains("<m:rad>"));
        assert!(conv.mathml.contains("<mfrac>"));
        assert!(conv.typst.contains("sqrt(c)"));
        assert!(conv.asciimath.contains("(a+b)/(\\sqrt{c})") || conv.asciimath.contains("sqrt(c)"));
        assert!(conv.warnings.iter().any(|w| w.contains("\\customop")));
    }

    #[test]
    fn structured_document_exports_markdown_latex_and_docx() {
        let doc = StructuredDocument {
            title: "Sample".into(),
            nodes: vec![
                DocNode::Heading {
                    level: 1,
                    text: "第一章 概述".into(),
                    bounds: None,
                },
                DocNode::Paragraph {
                    text: "支持中文、公式与表格导出。".into(),
                    bounds: None,
                },
                DocNode::Formula {
                    latex: r"\frac{1}{2}".into(),
                    bounds: None,
                },
                DocNode::ImageRef {
                    caption: "图 1".into(),
                    file_name: "fig1.png".into(),
                    bounds: None,
                },
            ],
        };
        assert!(doc.to_markdown().contains("# 第一章 概述"));
        assert!(doc.to_latex().contains("\\section{第一章 概述}"));

        let path = std::env::temp_dir().join(format!("pxpaste_doc_{}.docx", uuid::Uuid::new_v4()));
        let sz = doc.export_docx(&path).unwrap();
        assert!(sz > 200);
        let _ = std::fs::remove_file(&path);
    }
}

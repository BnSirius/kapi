//! Zero-dependency, bounded RFC 4180 CSV parser for offline history imports.
//!
//! Handles UTF-8 BOM, CRLF/LF/CR line endings, quoted fields with embedded
//! commas, escaped double quotes (`""`), and multi-line quoted fields.
//! Malformed rows are reported per-row so callers can skip and count them
//! without panicking or allocating unbounded memory.
use crate::import::{ImportError, ParseOutput};
use kapi_model::Event;
use std::collections::HashMap;

/// Maximum bytes allowed for a single CSV field (256 KiB).
pub const MAX_FIELD_BYTES: usize = 256 * 1024;
/// Maximum columns allowed in a single CSV row.
pub const MAX_COLUMNS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CsvRowError {
    UnclosedQuote,
    MalformedQuote,
    FieldTooLarge,
    TooManyColumns,
}

/// Case-insensitive, whitespace-trimmed header lookup table.
#[derive(Debug, Clone, Default)]
pub struct HeaderMap {
    columns: HashMap<String, usize>,
}

impl HeaderMap {
    pub fn from_row(headers: &[String]) -> Self {
        let mut columns = HashMap::with_capacity(headers.len());
        for (idx, raw) in headers.iter().enumerate() {
            let key = raw.trim().to_ascii_lowercase();
            if !key.is_empty() {
                columns.entry(key).or_insert(idx);
            }
        }
        Self { columns }
    }

    pub fn index(&self, name: &str) -> Option<usize> {
        self.columns.get(&name.to_ascii_lowercase()).copied()
    }

    pub fn has_any(&self, names: &[&str]) -> bool {
        names.iter().any(|name| self.index(name).is_some())
    }

    /// Returns the first matching column value from `row`, trimmed of ASCII/Unicode whitespace.
    pub fn get<'a>(&self, row: &'a [String], names: &[&str]) -> Option<&'a str> {
        for name in names {
            if let Some(idx) = self.index(name) {
                if let Some(val) = row.get(idx) {
                    let trimmed = val.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed);
                    }
                }
            }
        }
        None
    }
}

/// Streaming RFC 4180 CSV reader over a UTF-8 string slice.
pub struct CsvReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> CsvReader<'a> {
    pub fn new(input: &'a str) -> Self {
        let trimmed = input.strip_prefix('\u{feff}').unwrap_or(input);
        Self {
            bytes: trimmed.as_bytes(),
            pos: 0,
        }
    }

    /// Reads the next non-empty CSV row, or `None` at EOF.
    pub fn next_row(&mut self) -> Option<Result<Vec<String>, CsvRowError>> {
        loop {
            if self.pos >= self.bytes.len() {
                return None;
            }
            // Skip completely empty lines between records.
            match self.bytes[self.pos] {
                b'\n' => {
                    self.pos += 1;
                    continue;
                }
                b'\r' => {
                    self.pos += 1;
                    if self.bytes.get(self.pos) == Some(&b'\n') {
                        self.pos += 1;
                    }
                    continue;
                }
                _ => break,
            }
        }
        Some(self.parse_row())
    }

    fn parse_row(&mut self) -> Result<Vec<String>, CsvRowError> {
        let mut fields = Vec::new();
        loop {
            if fields.len() >= MAX_COLUMNS {
                self.skip_to_line_end();
                return Err(CsvRowError::TooManyColumns);
            }
            let field = if self.bytes.get(self.pos) == Some(&b'"') {
                self.parse_quoted_field()
            } else {
                self.parse_unquoted_field()
            };
            match field {
                Ok((value, more_fields)) => {
                    fields.push(value);
                    if !more_fields {
                        return Ok(fields);
                    }
                }
                Err(err) => {
                    if err != CsvRowError::UnclosedQuote {
                        self.skip_to_line_end();
                    }
                    return Err(err);
                }
            }
        }
    }

    fn parse_quoted_field(&mut self) -> Result<(String, bool), CsvRowError> {
        // Consume opening quote.
        self.pos += 1;
        let mut out = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                if self.bytes.get(self.pos) == Some(&b'"') {
                    // Escaped quote inside quoted field.
                    self.pos += 1;
                    if out.len() >= MAX_FIELD_BYTES {
                        return Err(CsvRowError::FieldTooLarge);
                    }
                    out.push(b'"');
                    continue;
                }
                // End of quoted field: must be followed by ',', line break, or EOF.
                let more = match self.bytes.get(self.pos) {
                    None => false,
                    Some(b',') => {
                        self.pos += 1;
                        true
                    }
                    Some(b'\n') => {
                        self.pos += 1;
                        false
                    }
                    Some(b'\r') => {
                        self.pos += 1;
                        if self.bytes.get(self.pos) == Some(&b'\n') {
                            self.pos += 1;
                        }
                        false
                    }
                    Some(_) => return Err(CsvRowError::MalformedQuote),
                };
                // Safety: input was valid `&str`, and we only split at ASCII `"` bytes.
                let text = String::from_utf8(out).map_err(|_| CsvRowError::MalformedQuote)?;
                return Ok((text, more));
            }
            if out.len() >= MAX_FIELD_BYTES {
                return Err(CsvRowError::FieldTooLarge);
            }
            out.push(b);
        }
        Err(CsvRowError::UnclosedQuote)
    }

    fn parse_unquoted_field(&mut self) -> Result<(String, bool), CsvRowError> {
        let start = self.pos;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b',' => {
                    let end = self.pos;
                    self.pos += 1;
                    return Self::finish_unquoted(&self.bytes[start..end], true);
                }
                b'\n' => {
                    let end = self.pos;
                    self.pos += 1;
                    return Self::finish_unquoted(&self.bytes[start..end], false);
                }
                b'\r' => {
                    let end = self.pos;
                    self.pos += 1;
                    if self.bytes.get(self.pos) == Some(&b'\n') {
                        self.pos += 1;
                    }
                    return Self::finish_unquoted(&self.bytes[start..end], false);
                }
                b'"' => return Err(CsvRowError::MalformedQuote),
                _ => {
                    if self.pos - start >= MAX_FIELD_BYTES {
                        return Err(CsvRowError::FieldTooLarge);
                    }
                    self.pos += 1;
                }
            }
        }
        Self::finish_unquoted(&self.bytes[start..self.pos], false)
    }

    fn finish_unquoted(slice: &[u8], more: bool) -> Result<(String, bool), CsvRowError> {
        let text = std::str::from_utf8(slice)
            .map_err(|_| CsvRowError::MalformedQuote)?
            .to_owned();
        Ok((text, more))
    }

    fn skip_to_line_end(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'\n' => {
                    self.pos += 1;
                    break;
                }
                b'\r' => {
                    self.pos += 1;
                    if self.bytes.get(self.pos) == Some(&b'\n') {
                        self.pos += 1;
                    }
                    break;
                }
                _ => self.pos += 1,
            }
        }
    }
}

/// Header requirements and error messages for [`parse_csv`].
pub struct CsvSpec {
    pub invalid_header_msg: &'static str,
    pub missing_header_msg: &'static str,
    /// Each inner slice is a group of alternative column names (at least one must exist).
    pub required_headers: &'static [&'static [&'static str]],
}

/// Bounded RFC 4180 CSV import driver.
///
/// Owns header initialization, required-column verification, record counting,
/// overflow handling, malformed-row skipping, and `skipped` accounting for rows
/// that emit no events.
pub fn parse_csv<F>(
    text: &str,
    max_records: usize,
    spec: CsvSpec,
    mut on_row: F,
) -> Result<ParseOutput, ImportError>
where
    F: FnMut(&HeaderMap, &[String], &mut Vec<Event>),
{
    let mut reader = CsvReader::new(text);
    let Some(header_res) = reader.next_row() else {
        return Ok(ParseOutput::default());
    };
    let header_row = header_res.map_err(|_| ImportError::InvalidFormat(spec.invalid_header_msg))?;
    let headers = HeaderMap::from_row(&header_row);
    if spec
        .required_headers
        .iter()
        .any(|group| !headers.has_any(group))
    {
        return Err(ImportError::InvalidFormat(spec.missing_header_msg));
    }

    let mut out = ParseOutput::default();
    let mut records = 0usize;
    while let Some(row_res) = reader.next_row() {
        records += 1;
        if records > max_records {
            return Err(ImportError::TooManyRecords { max_records });
        }
        let Ok(row) = row_res else {
            out.skipped += 1;
            continue;
        };
        let before = out.events.len();
        on_row(&headers, &row, &mut out.events);
        if out.events.len() == before {
            out.skipped += 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bom_quotes_escaped_quotes_and_multiline_fields() {
        let input = "\u{feff}Title,Author,Notes\r\n\
            \"Dune, Part 1\",\"Frank \"\"F\"\" Herbert\",\"Line 1\nLine 2\"\r\n\
            Foundation,Isaac Asimov,Plain\n";
        let mut reader = CsvReader::new(input);
        let header = reader.next_row().unwrap().unwrap();
        assert_eq!(header, vec!["Title", "Author", "Notes"]);
        let row1 = reader.next_row().unwrap().unwrap();
        assert_eq!(
            row1,
            vec!["Dune, Part 1", "Frank \"F\" Herbert", "Line 1\nLine 2"]
        );
        let row2 = reader.next_row().unwrap().unwrap();
        assert_eq!(row2, vec!["Foundation", "Isaac Asimov", "Plain"]);
        assert!(reader.next_row().is_none());
    }

    #[test]
    fn reports_malformed_rows_and_continues() {
        let input = "A,B\n\"bad\"extra,1\nok,2\n\"unclosed,3";
        let mut reader = CsvReader::new(input);
        assert_eq!(reader.next_row().unwrap().unwrap(), vec!["A", "B"]);
        assert_eq!(reader.next_row().unwrap(), Err(CsvRowError::MalformedQuote));
        assert_eq!(reader.next_row().unwrap().unwrap(), vec!["ok", "2"]);
        assert_eq!(reader.next_row().unwrap(), Err(CsvRowError::UnclosedQuote));
        assert!(reader.next_row().is_none());
    }

    #[test]
    fn enforces_column_and_field_bounds() {
        let too_many = (0..=MAX_COLUMNS)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let mut reader = CsvReader::new(&too_many);
        assert_eq!(reader.next_row().unwrap(), Err(CsvRowError::TooManyColumns));

        let huge_field = "a".repeat(MAX_FIELD_BYTES + 1);
        let mut reader = CsvReader::new(&huge_field);
        assert_eq!(reader.next_row().unwrap(), Err(CsvRowError::FieldTooLarge));
    }
}

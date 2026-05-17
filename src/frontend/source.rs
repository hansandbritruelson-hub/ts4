use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(u32);

impl FileId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextOffset(usize);

impl TextOffset {
    pub const fn new(raw: usize) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> usize {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSpan {
    start: TextOffset,
    end: TextOffset,
}

impl TextSpan {
    pub fn new(start: TextOffset, end: TextOffset) -> Option<Self> {
        if start <= end {
            Some(Self { start, end })
        } else {
            None
        }
    }

    pub const fn empty(offset: TextOffset) -> Self {
        Self {
            start: offset,
            end: offset,
        }
    }

    pub const fn start(self) -> TextOffset {
        self.start
    }

    pub const fn end(self) -> TextOffset {
        self.end
    }

    pub const fn len(self) -> usize {
        self.end.raw() - self.start.raw()
    }

    pub const fn is_empty(self) -> bool {
        self.start.raw() == self.end.raw()
    }

    pub const fn contains(self, offset: TextOffset) -> bool {
        self.start.raw() <= offset.raw() && offset.raw() < self.end.raw()
    }

    pub fn cover(self, other: Self) -> Self {
        let start = if self.start <= other.start {
            self.start
        } else {
            other.start
        };
        let end = if self.end >= other.end {
            self.end
        } else {
            other.end
        };
        Self { start, end }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineColumn {
    pub line_index: usize,
    pub column_utf8: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceTextError {
    OffsetOutOfBounds {
        offset: TextOffset,
        len: usize,
    },
    InvalidLineIndex {
        line_index: usize,
        line_count: usize,
    },
    InvalidLineColumn {
        line_index: usize,
        column_utf8: usize,
    },
}

#[derive(Clone, Debug)]
pub struct SourceText {
    file_id: FileId,
    text: Arc<str>,
    line_starts: Vec<TextOffset>,
}

impl SourceText {
    pub fn new(file_id: FileId, text: impl Into<Arc<str>>) -> Self {
        let text = text.into();
        let line_starts = compute_line_starts(text.as_ref());
        Self {
            file_id,
            text,
            line_starts,
        }
    }

    pub const fn file_id(&self) -> FileId {
        self.file_id
    }

    pub fn text(&self) -> &str {
        self.text.as_ref()
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    pub fn full_span(&self) -> TextSpan {
        TextSpan {
            start: TextOffset::new(0),
            end: TextOffset::new(self.len()),
        }
    }

    pub fn span(&self, start: usize, end: usize) -> Option<TextSpan> {
        if end > self.len() {
            return None;
        }
        TextSpan::new(TextOffset::new(start), TextOffset::new(end))
    }

    pub fn text_for_span(&self, span: TextSpan) -> Option<&str> {
        self.text.get(span.start().raw()..span.end().raw())
    }

    pub fn line_content_span(&self, line_index: usize) -> Result<TextSpan, SourceTextError> {
        let line_span = self.line_span(line_index)?;
        let line_text = self
            .text_for_span(line_span)
            .expect("valid line span should slice source text");
        let trimmed_len = trim_line_terminator_len(line_text);
        Ok(TextSpan::new(
            line_span.start(),
            TextOffset::new(line_span.start().raw() + trimmed_len),
        )
        .expect("trimmed line span should stay ordered"))
    }

    pub fn line_content(&self, line_index: usize) -> Result<&str, SourceTextError> {
        let span = self.line_content_span(line_index)?;
        Ok(self
            .text_for_span(span)
            .expect("valid line content span should slice source text"))
    }

    pub fn line_span(&self, line_index: usize) -> Result<TextSpan, SourceTextError> {
        let start = *self
            .line_starts
            .get(line_index)
            .ok_or(SourceTextError::InvalidLineIndex {
                line_index,
                line_count: self.line_count(),
            })?;
        let end = self
            .line_starts
            .get(line_index + 1)
            .copied()
            .unwrap_or_else(|| TextOffset::new(self.len()));
        Ok(TextSpan { start, end })
    }

    pub fn line_index(&self, offset: TextOffset) -> Result<usize, SourceTextError> {
        if offset.raw() > self.len() {
            return Err(SourceTextError::OffsetOutOfBounds {
                offset,
                len: self.len(),
            });
        }

        match self.line_starts.binary_search(&offset) {
            Ok(index) => Ok(index),
            Err(next_index) => Ok(next_index.saturating_sub(1)),
        }
    }

    pub fn line_column(&self, offset: TextOffset) -> Result<LineColumn, SourceTextError> {
        let line_index = self.line_index(offset)?;
        let line_start = self.line_starts[line_index];
        Ok(LineColumn {
            line_index,
            column_utf8: offset.raw() - line_start.raw(),
        })
    }

    pub fn offset_at_line_column(
        &self,
        line_index: usize,
        column_utf8: usize,
    ) -> Result<TextOffset, SourceTextError> {
        let line_span = self.line_span(line_index)?;
        let offset = line_span.start().raw() + column_utf8;
        if offset > line_span.end().raw() {
            return Err(SourceTextError::InvalidLineColumn {
                line_index,
                column_utf8,
            });
        }
        Ok(TextOffset::new(offset))
    }
}

fn compute_line_starts(text: &str) -> Vec<TextOffset> {
    let mut starts = vec![TextOffset::new(0)];
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        let mut next_offset = index + ch.len_utf8();
        match ch {
            '\r' => {
                if matches!(chars.peek(), Some((_, '\n'))) {
                    if let Some((lf_index, lf)) = chars.next() {
                        next_offset = lf_index + lf.len_utf8();
                    }
                }
                starts.push(TextOffset::new(next_offset));
            }
            '\n' | '\u{2028}' | '\u{2029}' => {
                starts.push(TextOffset::new(next_offset));
            }
            _ => {}
        }
    }
    starts
}

fn trim_line_terminator_len(line_text: &str) -> usize {
    if let Some(stripped) = line_text.strip_suffix("\r\n") {
        stripped.len()
    } else if let Some(stripped) = line_text.strip_suffix(['\n', '\r', '\u{2028}', '\u{2029}']) {
        stripped.len()
    } else {
        line_text.len()
    }
}

#[cfg(test)]
mod tests {
    use super::{FileId, LineColumn, SourceText, SourceTextError, TextOffset};

    #[test]
    fn tracks_line_starts_for_mixed_terminators() {
        let source = SourceText::new(FileId::new(7), "alpha\r\nbeta\n\u{2028}gamma\rdelta");
        assert_eq!(source.line_count(), 5);

        let spans = (0..source.line_count())
            .map(|line| source.line_span(line).unwrap())
            .map(|span| source.text_for_span(span).unwrap().to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            spans,
            vec!["alpha\r\n", "beta\n", "\u{2028}", "gamma\r", "delta"]
        );
    }

    #[test]
    fn maps_offsets_to_line_columns_and_back() {
        let source = SourceText::new(
            FileId::new(1),
            "let cafe = 'caf\u{00e9}';\nconst value = 1;",
        );
        let cafe_offset = TextOffset::new(source.text().find("caf\u{00e9}").unwrap());

        let line_column = source.line_column(cafe_offset).unwrap();
        assert_eq!(
            line_column,
            LineColumn {
                line_index: 0,
                column_utf8: 12
            }
        );
        assert_eq!(
            source
                .offset_at_line_column(line_column.line_index, line_column.column_utf8)
                .unwrap(),
            cafe_offset
        );
    }

    #[test]
    fn rejects_out_of_bounds_offsets() {
        let source = SourceText::new(FileId::new(3), "const answer = 42;");
        assert_eq!(
            source.line_index(TextOffset::new(4096)).unwrap_err(),
            SourceTextError::OffsetOutOfBounds {
                offset: TextOffset::new(4096),
                len: source.len(),
            }
        );
    }

    #[test]
    fn line_content_excludes_trailing_terminators() {
        let source = SourceText::new(FileId::new(9), "alpha\r\nbeta\n\u{2028}gamma\rdelta");
        let lines = (0..source.line_count())
            .map(|line| source.line_content(line).unwrap().to_string())
            .collect::<Vec<_>>();
        assert_eq!(lines, vec!["alpha", "beta", "", "gamma", "delta"]);
    }
}

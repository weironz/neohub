use neohub_types::{NeoHubError, Result};

/// Parsed RFC 9110 inclusive byte range `[start, end]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    pub fn len(self) -> u64 {
        self.end.saturating_sub(self.start) + 1
    }

    pub fn is_empty(self) -> bool {
        self.end < self.start
    }

    pub fn content_range_header(self, total_size: u64) -> String {
        format!("bytes {}-{}/{}", self.start, self.end, total_size)
    }

    /// Parse a single HTTP `Range: bytes=...` header value against `total_size`.
    /// Returns `Ok(None)` if the header is missing or not a `bytes=` range.
    pub fn parse_header(header: &str, total_size: u64) -> Result<Option<Self>> {
        let trimmed = header.trim();
        let Some(spec) = trimmed.strip_prefix("bytes=") else {
            return Ok(None);
        };
        // Only handle single range; ignore multipart syntax cleanly.
        let first = spec.split(',').next().unwrap_or("").trim();
        let Some((start_s, end_s)) = first.split_once('-') else {
            return Err(NeoHubError::RangeNotSatisfiable { total_size });
        };
        if total_size == 0 {
            return Err(NeoHubError::RangeNotSatisfiable { total_size: 0 });
        }

        let start_s = start_s.trim();
        let end_s = end_s.trim();

        if start_s.is_empty() {
            // Suffix range: bytes=-N
            let suffix: u64 = end_s
                .parse()
                .map_err(|_| NeoHubError::RangeNotSatisfiable { total_size })?;
            if suffix == 0 {
                return Err(NeoHubError::RangeNotSatisfiable { total_size });
            }
            let start = total_size.saturating_sub(suffix);
            Ok(Some(Self {
                start,
                end: total_size - 1,
            }))
        } else {
            let start: u64 = start_s
                .parse()
                .map_err(|_| NeoHubError::RangeNotSatisfiable { total_size })?;
            if start >= total_size {
                return Err(NeoHubError::RangeNotSatisfiable { total_size });
            }
            let end = if end_s.is_empty() {
                total_size - 1
            } else {
                let parsed: u64 = end_s
                    .parse()
                    .map_err(|_| NeoHubError::RangeNotSatisfiable { total_size })?;
                if parsed < start {
                    return Err(NeoHubError::RangeNotSatisfiable { total_size });
                }
                parsed.min(total_size - 1)
            };
            Ok(Some(Self { start, end }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_ranges() {
        assert_eq!(
            ByteRange::parse_header("bytes=0-9", 100).unwrap(),
            Some(ByteRange { start: 0, end: 9 })
        );
        assert_eq!(
            ByteRange::parse_header("bytes=50-", 100).unwrap(),
            Some(ByteRange { start: 50, end: 99 })
        );
        assert_eq!(
            ByteRange::parse_header("bytes=-20", 100).unwrap(),
            Some(ByteRange { start: 80, end: 99 })
        );
        assert_eq!(
            ByteRange::parse_header("bytes=90-500", 100).unwrap(),
            Some(ByteRange { start: 90, end: 99 })
        );
        assert!(ByteRange::parse_header("bytes=100-110", 100).is_err());
        assert!(ByteRange::parse_header("bytes=50-10", 100).is_err());
        assert!(ByteRange::parse_header("bytes=0-0", 0).is_err());
    }
}

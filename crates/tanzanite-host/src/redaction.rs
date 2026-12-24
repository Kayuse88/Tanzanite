//! Mask the exact bytes of declared secrets in output, including streamed logs.
use std::sync::Arc;

use axum::body::Bytes;
use futures_util::stream::{self, BoxStream, StreamExt};

/// Clones share the values for one Host session. Never include them in Debug.
#[derive(Clone, Default)]
pub(crate) struct Redactor {
    secrets: Arc<[String]>,
}

impl Redactor {
    pub(crate) fn new(secrets: impl IntoIterator<Item = String>) -> Self {
        let mut secrets: Vec<_> = secrets.into_iter().filter(|s| !s.is_empty()).collect();
        secrets.sort_unstable();
        secrets.dedup();
        Self {
            secrets: secrets.into(),
        }
    }

    pub(crate) fn redact(&self, text: &str) -> String {
        if self.secrets.is_empty() {
            return text.to_owned();
        }
        // A whole UTF-8 string can only match at a character boundary.
        String::from_utf8(self.redact_bytes(text.as_bytes())).expect("redacted UTF-8")
    }

    pub(crate) fn redact_bytes(&self, bytes: &[u8]) -> Vec<u8> {
        if self.secrets.is_empty() {
            return bytes.to_owned();
        }
        self.scan(bytes, true, &mut 0).0
    }

    /// Keep only a suffix that could still complete a match. Retain the number
    /// of bytes already hidden by a match that covers part of that suffix.
    /// Testing every start position also masks overlapping secrets in full.
    fn scan(&self, bytes: &[u8], eof: bool, covered: &mut usize) -> (Vec<u8>, usize) {
        let mut output = Vec::with_capacity(bytes.len());
        for (offset, &byte) in bytes.iter().enumerate() {
            let tail = &bytes[offset..];
            let mut matched = 0;
            for secret in self.secrets.iter().map(String::as_bytes) {
                if tail.starts_with(secret) {
                    matched = matched.max(secret.len());
                } else if !eof && secret.starts_with(tail) {
                    return (output, offset);
                }
            }
            if *covered == 0 {
                if matched > 0 {
                    output.extend_from_slice(b"***");
                } else {
                    output.push(byte);
                }
            }
            *covered = (*covered).max(matched).saturating_sub(1);
        }
        (output, bytes.len())
    }

    pub(crate) fn stream(
        &self,
        response: reqwest::Response,
    ) -> BoxStream<'static, Result<Bytes, reqwest::Error>> {
        if self.secrets.is_empty() {
            return response.bytes_stream().boxed();
        }
        let state = (self.clone(), Some(response), Vec::new(), 0);
        stream::try_unfold(
            state,
            |(mask, mut response, mut pending, mut covered)| async move {
                while let Some(source) = &mut response {
                    match source.chunk().await? {
                        Some(chunk) => pending.extend_from_slice(&chunk),
                        None => response = None,
                    }
                    let (output, used) = mask.scan(&pending, response.is_none(), &mut covered);
                    pending.drain(..used);
                    if !output.is_empty() {
                        return Ok(Some((
                            Bytes::from(output),
                            (mask, response, pending, covered),
                        )));
                    }
                }
                Ok(None)
            },
        )
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::TryStreamExt;

    fn redactor() -> Redactor {
        Redactor::new(["", "abc", "abcdef", "cdefg", "abc", "비밀"].map(str::to_owned))
    }

    #[test]
    fn masks_overlaps_and_ignores_empty_or_duplicate_secrets() {
        let mask = redactor();
        assert_eq!(
            mask.redact("ab abc abcdefg abcabc 비밀"),
            "ab *** *** ****** ***"
        );
        assert_eq!(mask.redact("abcde"), "***de");
        assert_eq!(Redactor::default().redact("abc"), "abc");
    }

    #[tokio::test]
    async fn stream_masks_across_byte_boundaries_and_flushes_partial_prefixes() {
        let input = "abcabcdefg/비밀/ab".as_bytes();
        let chunks = std::iter::once(Ok::<_, std::io::Error>(Bytes::from_static(b"\xff")))
            .chain(input.iter().map(|b| Ok(Bytes::copy_from_slice(&[*b]))));
        let body = reqwest::Body::wrap_stream(stream::iter(chunks));
        let response = reqwest::Response::from(axum::http::Response::new(body));
        let chunks = redactor()
            .stream(response)
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        assert_eq!(chunks.concat(), b"\xff******/***/ab");
    }

    #[test]
    fn a_live_stream_only_holds_back_a_possible_secret_prefix() {
        let mask = redactor();
        let (output, used) = mask.scan(b"ready\nabc", false, &mut 0);
        assert_eq!(output, b"ready\n");
        assert_eq!(used, output.len());
    }
}

// SPDX-License-Identifier: Apache-2.0
//! File Association and MIME Intent Routing service contract.

pub mod types;

pub use types::{FileAction, LaunchIntent, MimeType};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mime_detection_from_path() {
        assert_eq!(
            MimeType::from_path("/data/notes.md"),
            MimeType::TextMarkdown
        );
        assert_eq!(MimeType::from_path("/var/log/sys.log"), MimeType::TextPlain);
        assert_eq!(MimeType::from_path("/doc/index.html"), MimeType::TextHtml);
        assert_eq!(MimeType::from_path("/paper.pdf"), MimeType::ApplicationPdf);
        assert_eq!(MimeType::from_path("/src/main.rs"), MimeType::TextSource);
        assert_eq!(MimeType::from_path("/img/cat.png"), MimeType::ImagePng);
        assert_eq!(MimeType::from_path("/img/cat.jpg"), MimeType::ImageJpeg);
        assert_eq!(MimeType::from_path("/bin/editor"), MimeType::ApplicationElf);
        assert_eq!(MimeType::from_path("/unknown.xyz"), MimeType::Unknown);
    }

    #[test]
    fn test_mime_magic_detection() {
        assert_eq!(
            MimeType::from_magic(b"\x7fELF\x02\x01\x01\x00"),
            Some(MimeType::ApplicationElf)
        );
        assert_eq!(
            MimeType::from_magic(b"%PDF-1.4\n"),
            Some(MimeType::ApplicationPdf)
        );
        assert_eq!(
            MimeType::from_magic(b"\x89PNG\r\n\x1a\n"),
            Some(MimeType::ImagePng)
        );
        assert_eq!(
            MimeType::from_magic(b"\xff\xd8\xff\xe0"),
            Some(MimeType::ImageJpeg)
        );
        assert_eq!(
            MimeType::from_magic(b"P6 800 600"),
            Some(MimeType::ImagePpm)
        );
        assert_eq!(MimeType::from_magic(b"hello world"), None);
        assert_eq!(MimeType::from_magic(b"P3rd quarter notes"), None);
    }
}

use std::borrow::Cow;

#[cfg(test)]
use crate::VarLenType;
use crate::{error::Error, sql_read_bytes::SqlReadBytes, tds::Collation, ColumnData};

/// datarig: a `char` or `varchar` value: [`code_page_value`] of its bytes.
pub(crate) async fn decode_code_page<R>(
    src: &mut R,
    len: usize,
    collation: Option<Collation>,
) -> crate::Result<ColumnData<'static>>
where
    R: SqlReadBytes + Unpin,
{
    let Some(buf) = super::plp::decode(src, len).await? else {
        return Ok(ColumnData::String(None));
    };
    let collation = collation
        .as_ref()
        .ok_or_else(|| Error::Protocol("string column missing collation".into()))?;
    Ok(code_page_value(collation, buf))
}

/// datarig: the text of `buf`, a `char`, `varchar` or `text` value, decoded with the code page of
/// its column's `collation`; when that code page has no table here, or the table does not define
/// the bytes, the bytes themselves (`ColumnData::Binary`), which the column's character type says
/// are text not decoded. Upstream failed the whole result with `Error::Encoding` instead.
///
/// datarig: the bytes of 936 and 950 too (tables `GB18030` and `BIG5` here), whatever they hold:
/// those tables give other characters than the server's for some bytes (private use, user-defined
/// areas), so the caller decodes them with the server's own tables.
pub(crate) fn code_page_value(collation: &Collation, buf: Vec<u8>) -> ColumnData<'static> {
    let text = collation
        .encoding()
        .ok()
        .filter(|&encoding| encoding != encoding_rs::GB18030 && encoding != encoding_rs::BIG5)
        .and_then(|encoding| {
            encoding
                .decode_without_bom_handling_and_without_replacement(buf.as_ref())
                .map(Cow::into_owned)
        });
    match text {
        Some(text) => ColumnData::String(Some(text.into())),
        None => ColumnData::Binary(Some(buf.into())),
    }
}

/// datarig: the text of `buf`, UTF-16 in little-endian bytes, or `None` when it is not valid.
/// An odd length is out of step with the stream, which stays an error.
pub(crate) fn utf16(buf: &[u8]) -> crate::Result<Option<String>> {
    if !buf.len().is_multiple_of(2) {
        return Err(Error::Protocol("nvarchar: invalid plp length".into()));
    }
    let units = buf.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
    Ok(char::decode_utf16(units).collect::<Result<String, _>>().ok())
}

/// datarig: an `nchar`, `nvarchar` or `xml` value: its text, or its bytes when they are not valid
/// UTF-16 ([`ColumnData::InvalidUtf16`]). Upstream failed the whole result with a protocol error,
/// though the stream is in step, or with `Config::lossy_utf16_decoding` gave another text than the
/// value's without a word.
pub(crate) async fn decode_utf16<R>(
    src: &mut R,
    len: usize,
) -> crate::Result<Result<Option<String>, ColumnData<'static>>>
where
    R: SqlReadBytes + Unpin,
{
    let Some(buf) = super::plp::decode(src, len).await? else {
        return Ok(Ok(None));
    };
    Ok(match utf16(&buf)? {
        Some(text) => Ok(Some(text)),
        None => Err(ColumnData::InvalidUtf16(buf.into())),
    })
}

#[cfg(test)]
pub(crate) async fn decode<R>(
    src: &mut R,
    ty: VarLenType,
    len: usize,
    collation: Option<Collation>,
) -> crate::Result<Option<Cow<'static, str>>>
where
    R: SqlReadBytes + Unpin,
{
    use VarLenType::*;

    let data = super::plp::decode(src, len).await?;

    match (data, ty) {
        // Codepages other than UTF
        (Some(buf), BigChar) | (Some(buf), BigVarChar) => {
            let collation = collation
                .as_ref()
                .ok_or_else(|| Error::Protocol("string column missing collation".into()))?;
            let encoder = collation.encoding()?;

            let s = encoder
                .decode_without_bom_handling_and_without_replacement(buf.as_ref())
                .ok_or_else(|| Error::Encoding("invalid sequence".into()))?
                .to_string();

            Ok(Some(s.into()))
        }
        // UTF-16
        (Some(buf), _) => {
            if buf.len() % 2 != 0 {
                return Err(Error::Protocol("nvarchar: invalid plp length".into()));
            }

            // Decode UTF-16LE straight from the byte pairs, without first
            // collecting an intermediate `Vec<u16>` (one fewer full-buffer
            // allocation + copy per value).
            let units = buf.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]]));

            // NVARCHAR/NCHAR may be decoded losslessly when the connection opted
            // in (`Config::lossy_utf16_decoding`), replacing invalid surrogates
            // with U+FFFD so legacy rows holding unchecked UCS-2 stay readable.
            // XML (`ty == Xml`, routed here from `xml::decode`) is always strict,
            // regardless of the flag. Either way the `buf.len() % 2` guard above
            // already rejected desynced (odd) lengths.
            if matches!(ty, NChar | NVarchar) && src.context().lossy_utf16() {
                let s: String = char::decode_utf16(units)
                    .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .collect();
                Ok(Some(s.into()))
            } else {
                // Strict: invalid surrogates error, matching the previous
                // `String::from_utf16` behaviour.
                let s = char::decode_utf16(units)
                    .collect::<Result<String, _>>()
                    .map_err(|_| Error::Protocol("nvarchar: invalid UTF-16 sequence".into()))?;
                Ok(Some(s.into()))
            }
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql_read_bytes::test_utils::IntoSqlReadBytes;
    use bytes::{BufMut, BytesMut};

    // Lossy NVARCHAR decoding replaces an unpaired surrogate with U+FFFD.
    #[tokio::test]
    async fn nvarchar_lossy_replaces_lone_surrogate() {
        let mut buf = BytesMut::new();
        buf.put_u16_le(2); // fixed-size PLP length prefix
        buf.put_u16_le(0xD800); // unpaired high surrogate

        let mut reader = buf.into_sql_read_bytes();
        reader.context_mut().set_lossy_utf16(true);
        let value = decode(&mut reader, VarLenType::NVarchar, 40, None)
            .await
            .expect("lossy nvarchar must decode malformed UTF-16");
        assert_eq!(value.as_deref(), Some("\u{fffd}"));
    }

    // Strict is the default: an unpaired surrogate is a protocol error.
    #[tokio::test]
    async fn nvarchar_strict_rejects_lone_surrogate() {
        let mut buf = BytesMut::new();
        buf.put_u16_le(2);
        buf.put_u16_le(0xD800);

        let err = decode(
            &mut buf.into_sql_read_bytes(),
            VarLenType::NVarchar,
            40,
            None,
        )
        .await
        .expect_err("strict nvarchar must reject malformed UTF-16");
        assert!(matches!(err, Error::Protocol(_)));
    }

    // datarig: 936 and 950 values are their bytes, even ASCII or bytes the table here decodes;
    // 949 is still decoded, and a byte it does not define is its bytes.
    #[test]
    fn code_page_value_keeps_the_bytes_of_936_and_950() {
        let bytes = |data: ColumnData<'static>| match data {
            ColumnData::Binary(Some(bytes)) => bytes.into_owned(),
            other => panic!("expected the bytes, got {other:?}"),
        };
        for lcid in [0x0804, 0x1004, 0x0002_0804, 0x0404, 0x0c04, 0x1404, 0x0002_1404] {
            let collation = Collation::new(lcid, 0);
            for value in [vec![0xa2, 0xe3], vec![0xa4, 0x40], b"ab".to_vec()] {
                assert_eq!(bytes(code_page_value(&collation, value.clone())), value);
            }
        }
        for sort_id in [196, 197, 198, 199, 201, 202, 203] {
            let collation = Collation::new(0x0409, sort_id);
            assert_eq!(bytes(code_page_value(&collation, vec![0xa2, 0xe3])), [0xa2, 0xe3]);
        }
        let korean = Collation::new(0x0412, 0);
        assert!(matches!(
            code_page_value(&korean, vec![0xb0, 0xa1]),
            ColumnData::String(Some(text)) if text == "\u{ac00}"
        ));
        assert_eq!(bytes(code_page_value(&korean, vec![0xc9, 0xa1])), [0xc9, 0xa1]);
    }

    // A BigVarChar (non-UTF codepage) value with the collation omitted by the
    // server must return a protocol error rather than panicking on `unwrap`.
    #[tokio::test]
    async fn decode_bigvarchar_missing_collation_errors() {
        let mut buf = BytesMut::new();
        buf.put_u16_le(2); // fixed-size PLP length prefix
        buf.put_slice(&[0x41, 0x42]); // "AB" in an 8-bit codepage

        let err = decode(
            &mut buf.into_sql_read_bytes(),
            VarLenType::BigVarChar,
            2,
            None,
        )
        .await
        .expect_err("missing collation must error, not panic");

        match err {
            Error::Protocol(msg) => {
                assert!(
                    msg.contains("missing collation"),
                    "unexpected protocol message: {msg}"
                );
            }
            other => panic!("expected a protocol error, got {other:?}"),
        }
    }
}

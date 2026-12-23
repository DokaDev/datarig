use super::super::tests::{Pieces, utf16};
use super::*;
use crate::export::stream::{RowSink as _, TextWriter};
use crate::export::{self, Column, Element};

/// The keys, the objects, how they are put together and what the file was, or the first error.
type All = Result<(Vec<String>, Vec<Object>, Option<Form>, Whole), NotRead>;

fn read_in(file: &[u8], charset: Charset, size: usize, most: usize) -> All {
    let mut reader = Objects { most, ..Objects::new(Pieces { left: file, size }, charset) };
    let objects = reader.by_ref().collect::<Result<Vec<_>, _>>();
    if objects.is_err() {
        assert!(reader.next().is_none() && reader.whole().is_none(), "nothing after an error");
    }
    let whole = reader.whole();
    Ok((reader.keys().to_vec(), objects?, reader.form(), whole.expect("every object was read")))
}

/// The whole file, which must read the same whatever the pieces it comes in.
fn read_most(file: &[u8], charset: Charset, most: usize) -> All {
    let all = read_in(file, charset, usize::MAX, most);
    for size in [1, 2, 3, 5, 7] {
        let again = read_in(file, charset, size, most);
        assert!(again == all, "in pieces of {size} bytes: {:?}", String::from_utf8_lossy(file));
    }
    all
}

fn read(text: &str) -> All {
    read_most(text.as_bytes(), Charset::ByMark, MAX_ROW_BYTES)
}

/// Each object as `key=value` with the raw values, joined with spaces.
fn rows(text: &str) -> Vec<String> {
    let (keys, objects, ..) = read(text).unwrap_or_else(|e| panic!("{text:?}: {e:?}"));
    let row =
        |o: &Object| o.members.iter().map(|m| format!("{}={}", keys[m.key], o.raw(m))).collect::<Vec<_>>().join(" ");
    objects.iter().map(row).collect()
}

/// The row, the line, the character and why.
fn refused(text: &str) -> (u64, u64, u64, WhyNot) {
    let Err(e) = read(text) else { panic!("read: {text:?}") };
    (e.row, e.line, e.character, e.why)
}

#[test]
fn an_array_and_lines_give_their_objects() {
    let two = ["a=1 b=\"x\"", "a=2 b=null"];
    for (text, form) in [
        (r#"[{"a":1,"b":"x"},{"a":2,"b":null}]"#, Form::Array),
        (" [ { \"a\" : 1 , \"b\" : \"x\" }\r\n,\t{\"a\":2,\n\"b\":null} ] \n", Form::Array),
        ("{\"a\":1,\"b\":\"x\"}\n{\"a\":2,\"b\":null}", Form::Lines),
        ("\n\n{\"a\":1,\"b\":\"x\"}\r\n\r\n  {\"a\":2,\"b\":null}\r\n", Form::Lines),
        // An object may take several lines.
        ("{\n  \"a\": 1,\n  \"b\": \"x\"\n}\n{\n  \"a\": 2,\n  \"b\": null\n}\n", Form::Lines),
    ] {
        assert_eq!(rows(text), two, "{text:?}");
        assert_eq!(read(text).unwrap_or_else(|_| unreachable!()).2, Some(form));
    }
    assert_eq!(rows(r#"{"a":1}"#), ["a=1"]);
    assert_eq!(rows("[{}]"), [""]);
    for (text, form) in [("", None), (" \n", None), ("[]", Some(Form::Array)), ("[ \n ]", Some(Form::Array))] {
        let (keys, objects, is, whole) = read(text).unwrap_or_else(|_| panic!("{text:?}"));
        assert_eq!((keys.len(), objects.len(), is, whole.rows), (0, 0, form, 0));
        assert_eq!(whole.bytes, text.len() as u64);
    }
}

/// Every value is the file's own text: no number goes through a double, and nothing in an array or an
/// object changes.
#[test]
fn values_are_the_text_of_the_file() {
    let raw = [
        "12345678901234567890.1234567890",
        "-0",
        "1.50",
        "1E+400",
        "true",
        "false",
        "null",
        r#""a\u0041\/\n""#,
        r#"{ "x" : [ 1.0,  {} , [ ] ], "x":2 }"#,
        "[1,\n 2]",
        "[]",
        "{}",
        r#""}]{[""#,
        r#"["\"}", "\\"]"#,
    ];
    let kinds = [
        [Kind::Number; 4].as_slice(),
        &[Kind::Bool, Kind::Bool, Kind::Null, Kind::String, Kind::Object, Kind::Array, Kind::Array],
        &[Kind::Object, Kind::String, Kind::Array],
    ]
    .concat();
    let text = raw.iter().enumerate().map(|(i, v)| format!("\"k{i}\": {v}")).collect::<Vec<_>>().join(" ,");
    let (_, objects, ..) = read(&format!("[{{{text}}}]")).unwrap_or_else(|e| panic!("{e:?}"));
    let o = &objects[0];
    assert_eq!(o.members.iter().map(|m| o.raw(m)).collect::<Vec<_>>(), raw);
    assert_eq!(o.members.iter().map(|m| m.kind).collect::<Vec<_>>(), kinds);
}

#[test]
fn a_string_says_what_its_escapes_mean() {
    let says = |raw: &str| {
        let (_, objects, ..) = read(&format!("{{\"a\":{raw}}}")).unwrap_or_else(|e| panic!("{raw}: {e:?}"));
        objects[0].text(&objects[0].members[0]).into_owned()
    };
    for (raw, text) in [
        (r#""""#, ""),
        (r#""plain \ud55c\uae00""#, "plain \u{d55c}\u{ae00}"),
        (r#""\"\\\/\b\f\n\r\t""#, "\"\\/\u{8}\u{c}\n\r\t"),
        (r#""\u0000a\u00e9\uD83D\ude00.""#, "\0a\u{e9}\u{1f600}."),
        (r#""\\u0041\\""#, "\\u0041\\"),
        ("\"\u{1f600}\u{7f}\"", "\u{1f600}\u{7f}"),
        ("1.50", "1.50"),
    ] {
        assert_eq!(says(raw), text, "{raw}");
    }
}

/// A key that is missing is no `null`; the keys are those of all objects, and one written with an
/// escape is the same key.
#[test]
fn keys_are_known_by_their_first_place() {
    let text = "{\"a\":1,\"b\":2}\n{\"b\":null}\n{\"c\":3,\"\\u0061\":4}\n{\"A\":5}\n";
    let (keys, objects, ..) = read(text).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(keys, ["a", "b", "c", "A"]);
    let at = |o: &Object| o.members.iter().map(|m| m.key).collect::<Vec<_>>();
    assert_eq!(objects.iter().map(at).collect::<Vec<_>>(), [vec![0, 1], vec![1], vec![2, 0], vec![3]]);
    assert!(objects[1].get(0).is_none());
    assert_eq!(objects[1].get(1).map(|m| m.kind), Some(Kind::Null));
}

#[test]
fn rows_and_keys_have_their_lines() {
    let text = "[\n{\"a\": 1},\n\n  {\n \"a\": [\n1],\n \"b\"\n:\n2}]";
    let (_, objects, ..) = read(text).unwrap_or_else(|e| panic!("{e:?}"));
    let at = |o: &Object| (o.number, o.line, o.members.iter().map(|m| m.line).collect::<Vec<_>>());
    assert_eq!(objects.iter().map(at).collect::<Vec<_>>(), [(1, 2, vec![2]), (2, 4, vec![5, 7])]);
}

#[test]
fn what_is_wrong_is_said_with_its_place() {
    use WhyNot::*;
    let cases = [
        ("a,b\n1,2", (1, 1, 1, Start)),
        ("\n \"a\"", (1, 2, 2, Start)),
        ("[{\"a\":1}, 2]", (2, 1, 11, NotAnObject)),
        ("[[1]]", (1, 1, 2, NotAnObject)),
        ("{\"a\":1}\nnull", (2, 2, 1, NotAnObject)),
        ("[{\"a\":1},]", (2, 1, 10, Syntax)),
        ("[,{\"a\":1}]", (1, 1, 2, Syntax)),
        ("[{\"a\":1} {\"a\":2}]", (2, 1, 10, Syntax)),
        ("[{\"a\":1}]\n[", (2, 2, 1, AfterArray)),
        ("{\"a\":1}{\"a\":2}", (2, 1, 8, SameLine)),
        ("{\"a\":1} {\"a\":2}", (2, 1, 9, SameLine)),
        ("{\"a\":1},\n{\"a\":2}", (2, 1, 8, Syntax)),
        // The character counts, not the byte.
        ("{\"\u{d55c}\u{ae00}\": x}", (1, 1, 8, Syntax)),
        ("{\"a\":1,\n \"b\" 2}", (1, 2, 6, Syntax)),
        ("{\"a\":1]", (1, 1, 7, Syntax)),
        ("{\"a\":[1}, \"b\":[2]]}", (1, 1, 8, Syntax)),
        ("{\"a\":1,}", (1, 1, 8, Syntax)),
        ("{a:1}", (1, 1, 2, Syntax)),
        ("{'a':1}", (1, 1, 2, Syntax)),
        ("{\"a\":01}", (1, 1, 7, Syntax)),
        ("{\"a\":+1}", (1, 1, 6, Syntax)),
        ("{\"a\":.5}", (1, 1, 6, Syntax)),
        ("{\"a\":NaN}", (1, 1, 6, Syntax)),
        ("{\"a\":True}", (1, 1, 6, Syntax)),
        ("{\"a\":[1,]}", (1, 1, 9, Syntax)),
        ("{\"a\":{\"b\"}}", (1, 1, 10, Syntax)),
        ("{\"a\":\"x\ty\"}", (1, 1, 8, Syntax)),
        ("{\"a\":\"\\x\"}", (1, 1, 7, Syntax)),
        ("{\"a\":\"\\u12g4\"}", (1, 1, 7, Syntax)),
        ("{\"a\":1 // one\n}", (1, 1, 8, Syntax)),
        ("{\"a\":1}\n\u{feff}{\"a\":2}", (2, 2, 1, Syntax)),
        ("[{\"a\":1}", (2, 1, 9, Unfinished)),
        ("[", (1, 1, 2, Unfinished)),
        ("[{\"a\":1},\n", (2, 2, 1, Unfinished)),
        ("{\"a\":1,\n\"b\":\"x", (1, 2, 7, Unfinished)),
        ("{\"a\":tr", (1, 1, 8, Unfinished)),
        ("{\"a\":-", (1, 1, 7, Unfinished)),
        ("{\"a\":\"\\u00", (1, 1, 11, Unfinished)),
        ("{\"a\":x", (1, 1, 6, Syntax)),
        ("{\"a\":1,\n \"\\u0061\":2}", (1, 2, 2, KeyTwice("a".into()))),
        ("{\"a\":\"x\\ud83d\"}", (1, 1, 8, HalfPair)),
        ("{\"a\":\"\\ud83d\\u0041\"}", (1, 1, 7, HalfPair)),
        ("{\"a\":\"\\ude00\"}", (1, 1, 7, HalfPair)),
        ("{\"\\ud83dx\":1}", (1, 1, 3, HalfPair)),
    ];
    for (text, want) in cases {
        assert_eq!(refused(text), want, "{text:?}");
    }
}

/// Bytes that are no text are said where they are, also inside an object, whose text is counted only once it
/// is whole.
#[test]
fn bytes_that_are_no_text_have_their_place() {
    let place = |file: &[u8]| {
        let e = read_most(file, Charset::ByMark, MAX_ROW_BYTES).err().expect("refused");
        (e.row, e.line, e.character, e.why)
    };
    let not = WhyNot::Source(Why::NotUtf8);
    assert_eq!(place(b"\xff{\"a\":1}"), (1, 1, 1, not.clone()));
    assert_eq!(place(b"{\n\"a\":\"ok\xff\"}"), (1, 2, 8, not.clone()));
    assert_eq!(
        place(
            "{\"a\":1}\n{\"\u{d55c}\":\n \"".as_bytes().iter().chain(b"\xff").copied().collect::<Vec<_>>().as_slice()
        ),
        (2, 3, 3, not.clone())
    );
    assert_eq!(place(b"[{\"a\":1}, \xff"), (2, 1, 11, not));
    let mut half = utf16("{\"a\":\"xy", true, u16::to_le_bytes);
    half.extend([0x3d, 0xd8, b'"', 0]);
    assert_eq!(place(&half), (1, 1, 9, WhyNot::Source(Why::NotUtf16)));
}

/// In an object of a value a key may come twice and half a pair is only text: that is for the column to
/// judge.
#[test]
fn what_is_in_a_nested_value_is_only_checked_to_be_json() {
    assert_eq!(rows(r#"{"a":{"b":1,"b":"\ud83d"}}"#), [r#"a={"b":1,"b":"\ud83d"}"#]);
}

#[test]
fn an_object_has_a_most_length_and_a_file_a_most_of_keys() {
    let read = |text: &str| {
        read_most(text.as_bytes(), Charset::ByMark, 10).map(|a| a.1.len()).map_err(|e| (e.character, e.why))
    };
    assert_eq!(read("{\"a\":1234}\n{\"a\":1234}"), Ok(2));
    assert_eq!(read("  {\"a\":12345}"), Err((3, WhyNot::TooLong)));
    assert_eq!(read("  {\"a\":false}"), Err((3, WhyNot::TooLong)), "and not a wrong word");
    let keys = |n: usize| {
        let all = (0..n).map(|i| format!("\"{i}\":1")).collect::<Vec<_>>().join(",");
        read_in(format!("{{{all}}}").as_bytes(), Charset::ByMark, usize::MAX, MAX_ROW_BYTES)
    };
    assert!(keys(MAX_COLUMNS).is_ok());
    assert_eq!(keys(MAX_COLUMNS + 1).err().map(|e| e.why), Some(WhyNot::TooManyKeys));
}

#[test]
fn a_value_may_be_nested_as_deep_as_it_is_long() {
    let deep = 1_000_000;
    let text = format!("{{\"a\":{}{}}}", "[".repeat(deep), "]".repeat(deep));
    let (_, objects, ..) =
        read_in(text.as_bytes(), Charset::ByMark, usize::MAX, MAX_ROW_BYTES).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(objects[0].raw(&objects[0].members[0]).len(), 2 * deep);
}

#[test]
fn the_encodings_are_those_of_a_delimited_file() {
    let text = "[{\"\u{d55c}\":\"\u{ae00}\u{1f600}\"}]";
    let says = |file: &[u8], charset| {
        read_most(file, charset, MAX_ROW_BYTES)
            .map(|(keys, o, ..)| (keys[0].clone(), o[0].text(&o[0].members[0]).into_owned()))
    };
    let want = Ok(("\u{d55c}".to_string(), "\u{ae00}\u{1f600}".to_string()));
    assert_eq!(says(text.as_bytes(), Charset::ByMark), want);
    assert_eq!(says(format!("\u{feff}{text}").as_bytes(), Charset::ByMark), want);
    for bytes in [u16::to_le_bytes, u16::to_be_bytes] {
        assert_eq!(says(&utf16(text, true, bytes), Charset::ByMark), want);
    }
    assert_eq!(says(&utf16(text, false, u16::to_le_bytes), Charset::Utf16Le), want);
    let old = encoding_rs::EUC_KR;
    let bytes = old.encode("[{\"\u{d55c}\":\"\u{ae00}\"}]").0;
    assert_eq!(says(&bytes, Charset::Old(old)), Ok(("\u{d55c}".into(), "\u{ae00}".into())));
    let e = says(&bytes, Charset::ByMark).unwrap_err();
    assert_eq!((e.row, e.line, e.why), (1, 1, WhyNot::Source(Why::NotUtf8)));
}

/// What an export writes, in each of its three forms, comes back.
#[test]
fn an_export_is_read_back() {
    let column = |name: &'static str, kind| Column { name, kind };
    let columns = [
        column("id", export::Kind::Number),
        column("na\"me", export::Kind::Text),
        column("doc", export::Kind::Json),
        column("tags", export::Kind::Array(Element::Text)),
        column("ok", export::Kind::Bool),
    ];
    let v = Some;
    let table: Vec<export::Row> = vec![
        vec![
            v("12345678901234567890.10"),
            v("a\n\"\u{d55c}\"\u{1}"),
            v("{\"a\": [1, 2]}"),
            v("{x,NULL,\"a b\"}"),
            v("true"),
        ],
        vec![v("NaN"), None, v("null"), v("{}"), None],
    ];
    for format in [export::Format::Json, export::Format::JsonPretty, export::Format::JsonLines] {
        let mut file = Vec::new();
        let mut w = TextWriter::new(format.clone(), &columns, &mut file);
        w.begin().unwrap();
        w.rows(&table).unwrap();
        w.end().unwrap();
        drop(w);
        let text = String::from_utf8(file).unwrap();
        let (keys, objects, form, _) = read(&text).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        assert_eq!(keys, ["id", "na\"me", "doc", "tags", "ok"]);
        assert_eq!(form, Some(if format == export::Format::JsonLines { Form::Lines } else { Form::Array }));
        let says = |i: usize| {
            let o = &objects[i];
            // An indented file has its own spaces in what is nested.
            let bare = |m| o.text(m).split([' ', '\n']).collect::<String>();
            o.members
                .iter()
                .map(|m| if matches!(m.kind, Kind::Array | Kind::Object) { bare(m) } else { o.text(m).into() })
                .collect::<Vec<_>>()
        };
        assert_eq!(says(0)[..3], ["12345678901234567890.10", "a\n\"\u{d55c}\"\u{1}", "{\"a\":[1,2]}"]);
        assert_eq!(says(0)[3..], ["[\"x\",null,\"ab\"]", "true"]);
        assert_eq!(says(1), ["NaN", "null", "null", "[]", "null"]);
    }
}

/// A small deterministic random source (xorshift).
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// Files made of pieces of JSON at random, and right ones with a byte changed, are read or refused as
/// another JSON reader does it.
#[test]
fn it_takes_what_is_json_and_nothing_else() {
    const PARTS: [&str; 22] = [
        "{",
        "}",
        "[",
        "]",
        ",",
        ":",
        "\"a\"",
        "\"b\"",
        "\"\\n\"",
        "\"\\u0041\"",
        "1",
        "-0.5e3",
        "0",
        "true",
        "null",
        " ",
        "\n",
        "{\"a\":1}",
        "\"",
        "\\",
        "01",
        "x",
    ];
    let whole = r#"[{"a":1.5e-3,"b":[true,{"c":null}]},{"b":"x\u00e9\\","a":{}}]"#;
    let mut rng = Rng(0x1109);
    let (mut taken, mut not) = (0, 0);
    for round in 0..60_000 {
        let text = if round % 2 == 0 {
            let inside: String = (0..rng.below(9)).map(|_| PARTS[rng.below(PARTS.len())]).collect();
            format!("[{{{inside}}}]")
        } else {
            let mut b = whole.as_bytes().to_vec();
            for _ in 0..=rng.below(2) {
                let (at, with) = (rng.below(b.len()), PARTS[rng.below(PARTS.len())].as_bytes()[0]);
                b[at] = with;
            }
            String::from_utf8(b).unwrap()
        };
        let mine = read_in(text.as_bytes(), Charset::ByMark, 1 + rng.below(8), MAX_ROW_BYTES);
        let theirs = serde_json::from_str::<Vec<serde_json::Map<String, serde_json::Value>>>(&text);
        match (&mine, &theirs) {
            (Ok((keys, objects, ..)), Ok(all)) => {
                taken += 1;
                assert_eq!(objects.len(), all.len(), "{text}");
                for (o, other) in objects.iter().zip(all) {
                    assert_eq!(o.members.len(), other.len(), "{text}");
                    for m in &o.members {
                        let value: serde_json::Value = serde_json::from_str(o.raw(m)).unwrap();
                        assert_eq!(value, other[&keys[m.key]], "{text}");
                        assert!(m.kind != Kind::String || other[&keys[m.key]] == *o.text(m), "{text}");
                    }
                }
            }
            (Err(_), Err(_)) => not += 1,
            // It takes the last of two.
            (Err(NotRead { why: WhyNot::KeyTwice(_), .. }), Ok(_)) => {}
            _ => panic!("{text}: {:?} {:?}", mine.err(), theirs.err()),
        }
    }
    assert!(taken > 2_000 && not > 2_000, "{taken} taken, {not} not");
}

/// The text around an error is there for the message, the same whatever the pieces the file comes in
/// ([`read_most`] compares them), and never in a log.
#[test]
fn an_error_has_the_text_around_it() {
    let near = |text: &str| {
        let Err(e) = read(text) else { panic!("read: {text:?}") };
        let said = format!("{e:?}");
        let near = e.near.unwrap_or_else(|| panic!("{text:?}"));
        assert!(said.contains("near: Some(Near(..))"), "{said}");
        (near.before, near.after)
    };
    let of = |before: &str, after: &str| (before.to_string(), after.to_string());
    let long = r#"[{"a": "0123456789", "b": 200@x, "c": "0123456789 0123456789"}]"#;
    assert_eq!(near(long), of(r#"0123456789", "b": 200"#.split_at(1).1, r#"@x, "c": "0123456789"#));
    assert_eq!(near("{\"\u{ac00}\": \"\u{ac01}\u{ac02}\"\n x}"), of("{\"\u{ac00}\": \"\u{ac01}\u{ac02}\"\n ", "x}"));
    // It ends too early: nothing is after it.
    assert_eq!(near(r#"{"a": 1"#), of(r#"{"a": 1"#, ""));
    assert_eq!(near(r#"[{"a": 1}, "#), of("", ""));
    // Between two objects: what is there.
    assert_eq!(near("{\"a\": 1} {\"a\": 2, \"b\": \"0123456789\"}"), of("", "{\"a\": 2, \"b\": \"01234"));
    assert_eq!(near("[1, 2]"), of("", "1, 2]"));
    assert_eq!(near("id,name\n1,x\n"), of("", "id,name\n1,x\n"));
    // Bytes that are no text have none.
    let Err(e) = read_most(b"[{\"a\": \"\xff\"}]", Charset::ByMark, MAX_ROW_BYTES) else { panic!("read") };
    assert_eq!(e.near, None);
}

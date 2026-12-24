use super::*;

#[test]
fn a_number_is_written_out_as_the_same_number() {
    for (n, want) in [
        ("0", "0"),
        ("-0", "0"),
        ("0.00", "0"),
        ("0e5", "0"),
        ("1", "1"),
        ("1.0", "1"),
        ("-1.50", "-1.5"),
        ("1e3", "1000"),
        ("1.5E+3", "1500"),
        ("-12.5e-3", "-0.0125"),
        ("120e-1", "12"),
        ("1200", "1200"),
        ("1e-7", "0.0000001"),
        ("123.456e2", "12345.6"),
        ("12345678901234567890.123e3", "12345678901234567890123"),
    ] {
        assert_eq!(plain(n).as_deref(), Some(want), "{n}");
        let (a, b) = (digits(n).unwrap(), digits(want).unwrap());
        assert_eq!((a.1, a.2), (b.1, b.2), "{n}");
    }
    assert_eq!(plain("1e1001"), None, "a thousand zeros are no way to write a number");
    assert_eq!(plain("1e99999999999999999999"), None);
    assert_eq!([whole("1.0"), whole("2e2"), whole("1.5"), whole("1e-1")], ["1", "200", "1.5", "1e-1"]);
}

fn array(raw: &str, of: ArrayElement, ty: &str) -> Result<String, Unfit> {
    match items(raw, of, ty)? {
        Put::Items { text, .. } => Ok(text),
        _ => unreachable!(),
    }
}

#[test]
fn an_array_is_written_as_postgres_writes_it() {
    use ArrayElement::{Bool, Json, Number, Text};
    let cases = [
        (r#"[]"#, Text, "text[]", "{}"),
        (r#"[ "a" , "b c",null ]"#, Text, "text[]", r#"{a,"b c",NULL}"#),
        (
            r#"["","null","NULL","nul","a,b","{x}","q\"q","b\\b","t\tx","]","\u0041"]"#,
            Text,
            "text[]",
            "{\"\",\"null\",\"NULL\",nul,\"a,b\",\"{x}\",\"q\\\"q\",\"b\\\\b\",\"t\tx\",],A}",
        ),
        (r#"[["a","b"],[null,"d"]]"#, Text, "text[]", "{{a,b},{NULL,d}}"),
        (r#"[1.50, true]"#, Text, "text[]", "{1.50,true}"),
        (r#"[1,-2.0,3e2,1.5,null]"#, Number, "integer[]", "{1,-2,300,1.5,NULL}"),
        (r#"[1.50,1e3,"NaN"]"#, Number, "numeric(5,2)[]", "{1.50,1e3,NaN}"),
        (r#"[true,false,null,"true",1]"#, Bool, "boolean[]", "{t,f,NULL,t,t}"),
        (r#"["2026-01-02T03:04:05Z"]"#, Text, "timestamp with time zone[]", r#"{"2026-01-02 03:04:05+00"}"#),
        (r#"["2026-01-02T03:04:05Z"]"#, Text, "text[]", "{2026-01-02T03:04:05Z}"),
        (r#"[{"a": [1, "]"]}, 1.0,"x",null]"#, Json, "json[]", r#"{"{\"a\": [1, \"]\"]}",1.0,"\"x\"",NULL}"#),
    ];
    for (raw, of, ty, want) in cases {
        assert_eq!(array(raw, of, ty).as_deref(), Ok(want), "{raw}");
    }
    assert_eq!(array(r#"["a","b c",null,"NULL"]"#, Text, LABELS).as_deref(), Ok(r#"{a,"b c",NULL,"NULL"}"#));
    let odd = r#"["","null","{","}","\\\\","\"","\t"," "]"#;
    assert_eq!(
        array(odd, Text, LABELS).as_deref(),
        Ok("{\"\",\"null\",\"{\",\"}\",\"\\\\\\\\\",\"\\\"\",\"\t\",\" \"}")
    );
    assert_eq!(array(r#"["101",null]"#, Text, "bit(3)[]").as_deref(), Ok("{101,NULL}"));
    assert_eq!(array("[\"a\\u0000\"]", Text, "text[]"), Err(Unfit::Invalid(crate::edit::Invalid::Nul)));
    for (raw, of, ty) in [
        (r#"[{"a":1}]"#, Text, "text[]"),
        // Values, or a second dimension.
        (r#"[[1],[2]]"#, Json, "jsonb[]"),
        (r#"["a",1]"#, Text, LABELS),
        (r#"[true]"#, Text, LABELS),
        (r#"[101]"#, Text, "bit(3)[]"),
    ] {
        assert_eq!(array(raw, of, ty), Err(Unfit::Element), "{ty} {raw}");
    }
}

#[test]
fn arrays_of_numbers_are_the_same_by_their_numbers() {
    for (a, b, same) in [
        ("{1.0,0.1,1e10}", "{1,0.1,10000000000}", true),
        ("{{1,NULL},{2.50,3}}", "{{1,NULL},{2.5,3.00}}", true),
        ("{1.55}", "{1.6}", false),
        ("{1,2}", "{1}", false),
        ("{{1},{2}}", "{1,2}", false),
        ("{NULL}", "{0}", false),
        ("{-0}", "{0}", false),
        ("{12345678901234567890}", "{1.2345678901234567e+19}", false),
        ("{NaN}", "{NaN}", true),
    ] {
        assert_eq!(same_numbers(a, b), same, "{a} {b}");
    }
}

#[test]
fn arrays_of_json_are_the_same_but_for_blanks() {
    for (a, b, same) in [
        (r#"{"{\"a\":[1,2]}",2.50,NULL}"#, r#"{"{\"a\": [1, 2]}",2.50,NULL}"#, true),
        (r#"{"{\"a\":1}"}"#, r#"{"{\"a\": 2}"}"#, false),
        (r#"{"\"a b\""}"#, r#"{"\"ab\""}"#, false),
        (r#"{"{\"a\":1,\"a\":2}"}"#, r#"{"{\"a\": 2}"}"#, false),
        (r#"{"NULL"}"#, "{NULL}", false),
        ("{1,2}", "{12}", false),
        (r#"{"\"\\\"{\""}"#, r#"{"\"\\\"{\""}"#, true),
    ] {
        assert_eq!(same_json(a, b), same, "{a} {b}");
    }
}

#[test]
fn json_in_a_string_is_seen() {
    for (text, is) in [(" {\"a\":1}", true), ("[]", true), ("{a}", false), ("1", false), ("\"x\"", false), ("", false)]
    {
        assert_eq!(wrapped(text), is, "{text}");
    }
}

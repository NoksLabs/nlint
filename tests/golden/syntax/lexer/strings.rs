// Raw strings, byte and C strings, hashes inside and suffixes.
r"plain" r#"has "quotes""# r##"one # "# inside"## br"bytes" cr#"c"# "s"suffix
b'x' b"\x7f\n" c"nul-free \u{1F600}" '\\u{10FFFF}'

use super::*;

/// A bound holds on every leaf through optional and list composition.
#[test]
fn limited() {
    for n in [0,1,2,3] {
        let text="é".repeat(n);
        let mut bytes=Vec::new();
        list(&mut bytes,&[Some(text.clone()),None],|out,value|optional(out,value,|out,text|self::text(out,text)));
        let actual=Vec::<Option<String>>::limited(&mut Cursor::new(&bytes),4);
        assert_eq!(actual,(n<=2).then_some(vec![Some(text),None]));
        let mut data=Vec::new();
        self::bytes(&mut data,&vec![0;n]);
        assert_eq!(Vec::<u8>::limited(&mut Cursor::new(&data),2),(n<=2).then_some(vec![0;n]));
        if n>0 { assert_eq!(Vec::<u8>::limited(&mut Cursor::new(&data[..data.len()-1]),2),None); }
    }
}

/// Every edge of the varint's forms: written in the shortest form, read back alone and with bytes after it; the
/// shortest form only (a longer one refused); every value cut by a byte refused.
#[test]
fn varints() {
    let mut values = vec![0, 1, 0x7f, 0x80, 0xfff, 0x1000, u64::MAX];
    for k in 1..64 {
        values.extend([(1u64 << k) - 1, 1 << k]);
    }
    for v in values {
        let mut out = Vec::new();
        varint(&mut out, v);
        let n = out.len();
        let expect = match v {
            0..=0x7f => 1,
            _ => 1 + (64 - v.leading_zeros() as usize).saturating_sub(4).div_ceil(8).clamp(1, 8),
        };
        assert_eq!(n, expect, "{v}");
        out.extend([0xaa; 3]);
        let mut c = Cursor::new(&out);
        assert_eq!((c.varint(), c.left()), (Some(v), 3), "{v}");
        assert_eq!(Cursor::new(&out[..n - 1]).varint(), None, "{v} cut");
        // The same value one byte longer (one more byte after the marker) is not the shortest form.
        if n < 9 {
            let k = n;
            let top = if k == 8 { 0 } else { (v >> (8 * k)) as u8 & 0x0f };
            let longer: Vec<u8> = [0x80 | ((k - 1) as u8) << 4 | top].into_iter().chain(v.to_le_bytes()[..k].iter().copied()).collect();
            assert_eq!(Cursor::new(&longer).varint(), None, "{v} longer");
        }
    }
    // Longer forms of small values, and a 9-byte form with top bits set: refused.
    for bytes in [vec![0x80, 0x05], vec![0x90, 0x05, 0x00], vec![0x80, 0x7f], vec![0xa0, 0xff, 0x0f, 0x00], vec![0xf1, 0, 0, 0, 0, 0, 0, 0, 0]] {
        assert_eq!(Cursor::new(&bytes).varint(), None, "{bytes:?}");
    }
    assert_eq!(Cursor::new(&[0x80, 0x80]).varint(), Some(0x80));
    assert_eq!(Cursor::new(&[0x8f, 0xff]).varint(), Some(0xfff));
    assert_eq!(Cursor::new(&[0x90, 0x00, 0x10]).varint(), Some(0x1000));
}

/// A field's type is its range; signed values zigzag; strings are UTF-8; counts never exceed the bytes left.
#[test]
fn scalars() {
    let read = |bytes: &[u8]| (u8::element(&mut Cursor::new(bytes)), i32::element(&mut Cursor::new(bytes)));
    let mut out = Vec::new();
    varint(&mut out, 256);
    assert_eq!(read(&out), (None, Some(128)));
    let mut out = Vec::new();
    signed(&mut out, -3);
    assert_eq!(i64::element(&mut Cursor::new(&out)), Some(-3));
    assert_eq!(String::element(&mut Cursor::new(&[2, 0xc3, 0x28])), None);
    assert_eq!(Vec::<u8>::element(&mut Cursor::new(&[5, 1, 2])), None);
    assert_eq!(Vec::<u16>::element(&mut Cursor::new(&[0x8f, 0xff, 1])), None);
}

/// A dynamic value of every kind comes back as written; deeper than the limit is refused.
#[test]
fn values() {
    let v = Value::Map(vec![
        ("a".into(), Value::List(vec![Value::Null, Value::Bool(true), Value::Unsigned(u64::MAX), Value::Negative(-5)])),
        ("b".into(), Value::Float(1.5)),
        ("c".into(), Value::Bytes(vec![1, 2])),
        ("d".into(), Value::String("é".into())),
    ]);
    let mut out = Vec::new();
    v.write(&mut out);
    assert_eq!(Value::element(&mut Cursor::new(&out)), Some(v));
    let deep = |n: usize| [vec![8, 1]; 1].iter().cycle().take(n).flatten().copied().chain([0]).collect::<Vec<u8>>();
    assert_eq!(Value::element(&mut Cursor::new(&deep(64))).is_some(), true);
    assert_eq!(Value::element(&mut Cursor::new(&deep(65))), None);
    // Negative holds values below zero only.
    assert_eq!(Value::element(&mut Cursor::new(&[4, 2])), None);
}

/// Frames: type, size, header for classes with one, body; type 0, a size past the end, a header past the frame end
/// the body.
#[test]
fn frames_() {
    let classes = [Class { name: "a", first: 1, last: 127, header: false }, Class { name: "b", first: 128, last: 255, header: true }];
    let body = [1, 2, 9, 9, 200, 3, 1, 7, 8];
    let got: Vec<_> = frames(&body, &classes).collect();
    assert_eq!(got, vec![Some((1, 0, None, &[9u8, 9][..])), Some((200, 1, Some(&[7u8][..]), &[8u8][..]))]);
    for bad in [vec![0, 0], vec![1, 5, 1], vec![200, 1, 3]] {
        assert_eq!(frames(&bad, &classes).collect::<Vec<_>>(), vec![None], "{bad:?}");
    }
}

/// Every value one decode builds counts against one budget, shared by every cursor below its root (upstream 2dc162c9
/// testRemoteHelperCannotMakeTheAppBuildMoreValuesThanTheBudget): a value per byte (lists of `false`) as many as it
/// reads (the root, an item of nothing, is not counted); past it, in one list, in two nested containers that each fit
/// alone, or as a dynamic value, nothing does.
#[test]
fn budget() {
    let n = VALUES as usize;
    let falses = |n: usize| {
        let mut out = Vec::new();
        list(&mut out, &vec![false; n], |out, v| boolean(out, *v));
        out
    };
    assert!(Vec::<bool>::element(&mut Cursor::new(&falses(n))) == Some(vec![false; n]), "the whole budget");
    assert!(Vec::<bool>::element(&mut Cursor::new(&falses(n + 1))) == None, "one list past the budget");
    let mut two = Vec::new();
    list(&mut two, &[(), ()], |out, _| bytes(out, &falses(n / 2)));
    assert!(list_of(&mut Cursor::new(&two), |c| c.nested(Vec::<bool>::element)) == None::<Vec<Vec<bool>>>, "two nested halves");
    let mut value = Vec::new();
    Value::List(vec![Value::Bool(false); n + 1]).write(&mut value);
    assert!(Value::element(&mut Cursor::new(&value)) == None, "a dynamic list past the budget");
}

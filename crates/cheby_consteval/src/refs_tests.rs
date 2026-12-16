//! Tests of [`image_references`] and [`const_graph`] on images written by
//! hand in D-1188's format.

use cheby_runtime::layout::FieldKind;

use crate::{ConstField, ConstGraph, ConstObject, ConstRef, const_graph, image_references};

/// An image header: `CHBV`, format 1, the path, the object count.
fn header(path: &str, count: u8) -> Vec<u8> {
    let mut out = b"CHBV".to_vec();
    out.push(1);
    out.push(u8::try_from(path.len()).unwrap());
    out.extend_from_slice(path.as_bytes());
    out.push(count);
    out
}

/// A tag-3 reference to object `index` of the image of `path`.
fn extern_ref(path: &str, index: u8) -> Vec<u8> {
    let mut out = vec![3, u8::try_from(path.len()).unwrap()];
    out.extend_from_slice(path.as_bytes());
    out.push(index);
    out
}

#[test]
fn const_cache_image_references_lists_earlier_images() {
    // `app::b = (app::a's list, Some(3), "x", [app::c's object])`: objects
    // 0 a string, 1 a list holding a tag-3 reference, 2 the tuple.
    let mut bytes = header("app::b", 3);
    bytes.extend_from_slice(&[1, 2]); // root: object 2
    bytes.extend_from_slice(&[1, 1, b'x']); // 0: "x"
    bytes.extend_from_slice(&[12, 1]); // 1: a list of one element
    bytes.extend(extern_ref("app::c", 4));
    bytes.extend_from_slice(&[7, 4]); // 2: a tuple of four
    bytes.extend(extern_ref("app::a", 0));
    bytes.extend_from_slice(&[2, 8, 3, 0]); // the static `Some(3)`
    bytes.extend_from_slice(&[1, 0]);
    bytes.extend_from_slice(&[1, 1]);
    assert_eq!(
        image_references(&bytes),
        Some(vec!["app::a".into(), "app::c".into()])
    );
}

#[test]
fn const_cache_image_references_reads_maps_and_constructors() {
    // A map of one entry whose value is a user constructor with a raw
    // `Int` field and a uniform field referencing `app::a`.
    let mut bytes = header("app::m", 2);
    bytes.extend_from_slice(&[1, 1]); // root: object 1
    bytes.push(11);
    bytes.extend_from_slice(&7_u64.to_le_bytes()); // type key
    bytes.extend_from_slice(&[0, 2]); // constructor 0, two fields
    bytes.push(1); // `Int`, raw
    bytes.extend_from_slice(&5_u64.to_le_bytes());
    bytes.push(0); // `Value`, a reference
    bytes.extend(extern_ref("app::a", 2));
    bytes.extend_from_slice(&[13, 1]); // a map of one entry
    bytes.push(0);
    bytes.extend_from_slice(&3_u64.to_le_bytes()); // key: an immediate
    bytes.extend_from_slice(&[1, 0]); // value: object 0
    assert_eq!(image_references(&bytes), Some(vec!["app::a".into()]));
}

#[test]
fn const_cache_image_references_refuses_what_it_cannot_read() {
    let mut plain = header("app::n", 0);
    plain.extend_from_slice(&[0]);
    plain.extend_from_slice(&3_u64.to_le_bytes());
    assert_eq!(image_references(&plain), Some(Vec::new()));
    // Trailing bytes, a truncated image, another format and an address.
    let mut trailing = plain.clone();
    trailing.push(0);
    assert_eq!(image_references(&trailing), None);
    assert_eq!(image_references(&plain[..plain.len() - 1]), None);
    let mut other = plain.clone();
    other[4] = 2;
    assert_eq!(image_references(&other), None);
    let mut address = header("app::n", 0);
    address.push(4);
    address.extend_from_slice(&64_u64.to_le_bytes());
    assert_eq!(image_references(&address), None);
}

#[test]
fn const_graph_reads_objects_references_and_raw_fields() {
    // `app::m = ([F(5, app::a's object 2), Some(3)], "x")`.
    let mut bytes = header("app::m", 4);
    bytes.extend_from_slice(&[1, 3]); // root: object 3
    bytes.push(11); // 0: a constructor
    bytes.extend_from_slice(&7_u64.to_le_bytes());
    bytes.extend_from_slice(&[1, 2]); // constructor 1, two fields
    bytes.push(1); // `Int`, raw
    bytes.extend_from_slice(&5_u64.to_le_bytes());
    bytes.push(0);
    bytes.extend(extern_ref("app::a", 2));
    bytes.extend_from_slice(&[12, 2, 1, 0, 2, 8, 3, 0]); // 1: the list
    bytes.extend_from_slice(&[1, 1, b'x']); // 2: "x"
    bytes.extend_from_slice(&[7, 2, 1, 1, 1, 2]); // 3: the tuple
    let graph = const_graph(&bytes).unwrap();
    assert_eq!(&*graph.path, "app::m");
    assert_eq!(graph.root, ConstRef::Local(3));
    assert_eq!(
        graph.objects,
        vec![
            ConstObject::Ctor {
                ctor: None,
                index: 1,
                fields: vec![
                    ConstField::Raw(FieldKind::Int, 5),
                    ConstField::Value(ConstRef::Other {
                        path: "app::a".into(),
                        index: 2
                    }),
                ],
            },
            ConstObject::List(vec![
                ConstRef::Local(0),
                ConstRef::SomeInt {
                    value: 3,
                    wide: false
                }
            ]),
            ConstObject::String("x".into()),
            ConstObject::Tuple(vec![ConstRef::Local(1), ConstRef::Local(2)]),
        ]
    );
    // An object never holds one that comes after it.
    let mut forward = header("app::n", 1);
    forward.extend_from_slice(&[1, 0, 8, 1, 0]);
    assert_eq!(const_graph(&forward), None);
}

#[test]
fn const_graph_absorbs_parts_of_other_constants_and_names_whole_ones() {
    let int = |value| ConstRef::Int { value, wide: false };
    let graph = |path: &str, root, objects| ConstGraph {
        path: path.into(),
        root,
        objects,
    };
    let other = |path: &str, index| ConstRef::Other {
        path: path.into(),
        index,
    };
    // `a = ([1], 2)`, `b = [a.0, a]` and `c = b's a.0`, all of one object.
    let a = graph(
        "m::a",
        ConstRef::Local(1),
        vec![
            ConstObject::List(vec![int(1)]),
            ConstObject::Tuple(vec![ConstRef::Local(0), int(2)]),
        ],
    );
    let mut b = graph(
        "m::b",
        ConstRef::Local(0),
        vec![ConstObject::List(vec![
            other("m::a", 0),
            other("m::a", 1),
            other("m::a", 0),
        ])],
    );
    let mut c = graph("m::c", other("m::a", 0), Vec::new());
    let others = [("m::a".into(), a)].into();
    b.absorb(&others).unwrap();
    assert_eq!(
        b.objects,
        vec![
            ConstObject::List(vec![int(1)]),
            ConstObject::List(vec![
                ConstRef::Local(0),
                other("m::a", 1),
                ConstRef::Local(0)
            ]),
        ]
    );
    assert_eq!(b.root, ConstRef::Local(1));
    c.absorb(&others).unwrap();
    assert_eq!(c.root, ConstRef::Local(0));
    assert_eq!(c.objects, vec![ConstObject::List(vec![int(1)])]);
    // A number has no name to refer to, also when it is a whole constant.
    let half = graph("m::half", ConstRef::Local(0), vec![ConstObject::Float(0)]);
    let mut d = graph("m::d", other("m::half", 0), Vec::new());
    d.absorb(&[("m::half".into(), half)].into()).unwrap();
    assert_eq!(d.root, ConstRef::Local(0));
    assert_eq!(d.objects, vec![ConstObject::Float(0)]);
    b.root = other("m::x", 0);
    assert!(b.absorb(&others).is_err());
}

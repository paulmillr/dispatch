use super::*;
use messages::schema::Field;

static SHAPES: Schema = Schema {
    names: &["root", "choice", "row", "mode", "bits"],
    titles: &["root", "choice", "row", "mode", "bits"],
    labels: &[&[],&[(0,"none","")],&[],&[(0,"zero",""),(1,"one","")],&[]],
    types: &[
        Shape::Message(&[
            Field { name:"", scalar:"", form:Form::Named(1), secret:false,clock:false },
            Field { name:"", scalar:"", form:Form::List(&Form::Named(2)), secret:false,clock:false },
            Field { name:"", scalar:"", form:Form::Named(3), secret:false,clock:false },
            Field { name:"", scalar:"", form:Form::Named(4), secret:false,clock:false },
        ]),
        Shape::Union(&[(0, None)]),
        Shape::Struct(&[Field { name:"", scalar:"", form:Form::Named(3), secret:false,clock:false }]),
        Shape::Enum(2, &[0,1]),
        Shape::Flags(3),
    ], commands:&[], notifies:&[],
};

#[test]
fn nested_unknown_regions_are_kept_and_the_recorder_stays_strict() {
    let mut bytes=Vec::new();
    wire::varint(&mut bytes,7);wire::bytes(&mut bytes,&[40,41]);
    wire::varint(&mut bytes,2);wire::varint(&mut bytes,3);
    bytes.extend_from_slice(&[1,0,42, 9,0,43]);
    wire::varint(&mut bytes,300);wire::varint(&mut bytes,9);
    bytes.extend_from_slice(&[44,45]);
    let mut number=Vec::new();wire::varint(&mut number,300);
    assert_eq!(SHAPES.audit(Some(Form::Named(0)),&bytes),Some(vec![
        Unknown { ty:"choice",kind:"variant",number:Some(7),bytes:vec![40,41] },
        Unknown { ty:"row",kind:"fields",number:None,bytes:vec![42] },
        Unknown { ty:"mode",kind:"enum",number:Some(9),bytes:vec![9,0] },
        Unknown { ty:"row",kind:"fields",number:None,bytes:vec![43] },
        Unknown { ty:"mode",kind:"enum",number:Some(300),bytes:number },
        Unknown { ty:"bits",kind:"flags",number:Some(8),bytes:vec![9] },
        Unknown { ty:"root",kind:"fields",number:None,bytes:vec![44,45] },
    ]));
    assert_eq!(SHAPES.root(Some(Form::Named(0)),&bytes,false,None,0),None);
    let known=[0,0, 1,2, 1,0, 1,3];
    assert_eq!(SHAPES.audit(Some(Form::Named(0)),&known),Some(vec![]));
    assert_eq!(SHAPES.root(Some(Form::Named(0)),&known,false,None,0).unwrap().apply(&known),Some(known.to_vec()));
    // Unknown numeric enum/flag values have a known safe size; strict recording has always kept them.
    for (form,bytes,expected) in [
        (Form::Named(3),vec![9],Unknown{ty:"mode",kind:"enum",number:Some(9),bytes:vec![9]}),
        (Form::Named(4),vec![8],Unknown{ty:"bits",kind:"flags",number:Some(8),bytes:vec![8]}),
        (Form::Named(1),vec![7,0],Unknown{ty:"choice",kind:"variant",number:Some(7),bytes:vec![]}),
    ] {
        assert_eq!(SHAPES.audit(Some(form),&bytes),Some(vec![expected]));
        assert_eq!(SHAPES.root(Some(form),&bytes,false,None,0).unwrap().apply(&bytes),Some(bytes));
    }
    assert_eq!(SHAPES.audit(Some(Form::Named(0)),&[7,5,1]),None);
}

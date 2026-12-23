use boostvoronoi::prelude::*;
mod common;
use common::almost_equal;
use std::io::{BufReader, Cursor};

type I = i64;

#[test]
fn stress_test_11() -> Result<(), BvError> {
    let output = {
        let input = r#"0
3
570 8 245 194
838 785 8 157
-965 -572 934 858
"#;
        let br = BufReader::new(Cursor::new(input));
        let (points, segments) = read_boost_input_buffer::<I, _>(br)?;
        Builder::<I>::default()
            .with_vertices(points.iter())?
            .with_segments(segments.iter())?
            .build()?
    };
    assert_eq!(output.cells().len(), 9);
    let cell = output.cells()[0];
    assert_eq!(cell.id(), 0);
    let (_source_index, _cat) = cell.source_index_2();
    assert!(!cell.is_degenerate());
    assert!(cell.contains_point());
    assert!(!cell.contains_segment());
    let cell = output.cells()[1];
    assert_eq!(cell.id(), 1);
    let (_source_index, _cat) = cell.source_index_2();
    assert_eq!(_cat, SourceCategory::Segment);
    assert!(!cell.is_degenerate());
    assert!(!cell.contains_point());
    assert!(cell.contains_segment());
    let cell = output.cells()[2];
    assert_eq!(cell.id(), 2);
    let (_source_index, _cat) = cell.source_index_2();
    assert!(!cell.is_degenerate());
    assert!(cell.contains_point());
    assert!(!cell.contains_segment());
    let cell = output.cells()[3];
    assert_eq!(cell.id(), 3);
    let (_source_index, _cat) = cell.source_index_2();
    assert_eq!(_cat, SourceCategory::Segment);
    assert!(!cell.is_degenerate());
    assert!(!cell.contains_point());
    assert!(cell.contains_segment());
    let cell = output.cells()[4];
    assert_eq!(cell.id(), 4);
    let (_source_index, _cat) = cell.source_index_2();
    assert!(!cell.is_degenerate());
    assert!(cell.contains_point());
    assert!(!cell.contains_segment());
    let cell = output.cells()[5];
    assert_eq!(cell.id(), 5);
    let (_source_index, _cat) = cell.source_index_2();
    assert_eq!(_cat, SourceCategory::Segment);
    assert!(!cell.is_degenerate());
    assert!(!cell.contains_point());
    assert!(cell.contains_segment());
    let cell = output.cells()[6];
    assert_eq!(cell.id(), 6);
    let (_source_index, _cat) = cell.source_index_2();
    assert!(!cell.is_degenerate());
    assert!(cell.contains_point());
    assert!(!cell.contains_segment());
    let cell = output.cells()[7];
    assert_eq!(cell.id(), 7);
    let (_source_index, _cat) = cell.source_index_2();
    assert!(!cell.is_degenerate());
    assert!(cell.contains_point());
    assert!(!cell.contains_segment());
    let cell = output.cells()[8];
    assert_eq!(cell.id(), 8);
    let (_source_index, _cat) = cell.source_index_2();
    assert!(!cell.is_degenerate());
    assert!(cell.contains_point());
    assert!(!cell.contains_segment());
    assert_eq!(output.vertices().len(), 12);
    assert_eq!(output.edges().len(), 40);
    let v = output.vertices()[0];
    assert!(almost_equal(v.x(), 7.1092255, v.y(), 158.1772975));
    assert_eq!(v.get_incident_edge().unwrap(), 7);
    let v = output.vertices()[1];
    assert!(almost_equal(v.x(), 152.2153901, v.y(), 31.8763537));
    assert_eq!(v.get_incident_edge().unwrap(), 13);
    let v = output.vertices()[2];
    assert!(almost_equal(v.x(), 285.4865785, v.y(), 264.7426775));
    assert_eq!(v.get_incident_edge().unwrap(), 15);
    let v = output.vertices()[3];
    assert!(almost_equal(v.x(), 156.7970070, v.y(), -39.6584646));
    assert_eq!(v.get_incident_edge().unwrap(), 17);
    let v = output.vertices()[4];
    assert!(almost_equal(v.x(), 158.8011680, v.y(), -114.2576293));
    assert_eq!(v.get_incident_edge().unwrap(), 19);
    let v = output.vertices()[5];
    assert!(almost_equal(v.x(), 837.8290535, v.y(), 785.2259324));
    assert_eq!(v.get_incident_edge().unwrap(), 25);
    let v = output.vertices()[6];
    assert!(almost_equal(v.x(), 192.5889990, v.y(), -651.4547061));
    assert_eq!(v.get_incident_edge().unwrap(), 29);
    let v = output.vertices()[7];
    assert!(almost_equal(v.x(), 733.3522361, v.y(), 293.4272943));
    assert_eq!(v.get_incident_edge().unwrap(), 31);
    let v = output.vertices()[8];
    assert!(almost_equal(v.x(), 1283.0712790, v.y(), 196.7688510));
    assert_eq!(v.get_incident_edge().unwrap(), 33);
    let v = output.vertices()[9];
    assert!(almost_equal(v.x(), 1330.4718373, v.y(), 180.4196237));
    assert_eq!(v.get_incident_edge().unwrap(), 35);
    // What Boost makes of it, right or not
    let v = output.vertices()[10];
    assert!(almost_equal(v.x(), 8654.6198961, v.y(), -9394.7672606));
    assert_eq!(v.get_incident_edge().unwrap(), 37);
    let v = output.vertices()[11];
    assert!(almost_equal(v.x(), 2702052.4239050, v.y(), -3590103.5300668));
    assert_eq!(v.get_incident_edge().unwrap(), 39);
    Ok(())
}

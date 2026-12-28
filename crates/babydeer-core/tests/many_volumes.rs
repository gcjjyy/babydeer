//! Archives may have more volumes than a process may have open files. This test
//! has a program of its own because the limit applies to all threads.
#![cfg(unix)]

use std::fs;

use babydeer_core::{
    Ctx,
    extract::ExtractOptions,
    format::OpenOptions,
    ops::CreateRequest,
    output::MIN_VOLUME_SIZE,
    reader::Selection,
    testing::{Rng, TestBox},
    writer::CreateOptions,
};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

#[test]
fn hundreds_of_volumes_need_only_a_few_open_files() {
    let limit = Rlimit {
        current: Some(48),
        ..getrlimit(Resource::Nofile)
    };
    setrlimit(Resource::Nofile, limit).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in");
    fs::create_dir(&input).unwrap();
    let mut rng = Rng(3);
    // Large enough for extracting with several threads.
    for n in 0..20 {
        fs::write(input.join(format!("{n:02}")), rng.bytes(250_000)).unwrap();
    }
    let request = CreateRequest {
        output: dir.path().join("x.tbox"),
        inputs: vec![input.clone()],
        options: CreateOptions {
            volume_size: Some(MIN_VOLUME_SIZE),
            ..CreateOptions::default()
        },
        ..CreateRequest::default()
    };
    let engine = TestBox::engine();
    let ctx = Ctx::builder().threads(4).build();
    let volumes = engine
        .create_from_files(&request, &ctx)
        .unwrap()
        .summary
        .files;
    assert!(volumes.len() > 64);

    let mut archive = engine
        .open(&volumes[60], &OpenOptions::default(), &ctx)
        .unwrap();
    assert!(archive.test(&Selection::All, &ctx).unwrap().is_ok());
    let out = dir.path().join("out");
    let report = archive.extract(&ExtractOptions::new(&out), &ctx).unwrap();
    assert!(report.is_complete());
    for item in fs::read_dir(&input).unwrap() {
        let item = item.unwrap();
        let copy = out.join("in").join(item.file_name());
        assert!(fs::read(copy).unwrap() == fs::read(item.path()).unwrap());
    }
}

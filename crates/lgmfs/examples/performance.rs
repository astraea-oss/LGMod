//! Warm-cache paired throughput fixture. Never accesses a real game or mount.
use fuser::MountOption;
use lgmfs::{
    manifest::{MANIFEST_VERSION, ProjectionManifest},
    projection::ProjectionFs,
};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    time::Instant,
};

fn sequential(root: &Path) -> f64 {
    let started = Instant::now();
    let mut buffer = vec![0_u8; 1024 * 1024];
    let mut bytes = 0;
    for _ in 0..4 {
        let mut file = File::open(root.join("large.bin")).unwrap();
        loop {
            let count = file.read(&mut buffer).unwrap();
            if count == 0 {
                break;
            }
            bytes += count;
            std::hint::black_box(&buffer[..count]);
        }
    }
    assert_eq!(bytes, 4 * 256 * 1024 * 1024);
    started.elapsed().as_secs_f64()
}

fn lookups(root: &Path) -> f64 {
    let paths: Vec<_> = (0..2048)
        .map(|i| root.join(format!("small/{i}.bin")))
        .collect();
    let started = Instant::now();
    for _ in 0..64 {
        for i in 0..paths.len() {
            assert_eq!(
                fs::metadata(&paths[(i * 1031) % paths.len()])
                    .unwrap()
                    .len(),
                16
            );
        }
    }
    started.elapsed().as_secs_f64()
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn main() {
    let temp = tempfile::TempDir::new().unwrap();
    let base = temp.path().join("base");
    let mods = temp.path().join("mods");
    let output = temp.path().join("output");
    for path in [&base, &mods, &output, &base.join("small")] {
        fs::create_dir(path).unwrap();
    }
    let mut large = File::create(base.join("large.bin")).unwrap();
    let block = vec![0x5a_u8; 1024 * 1024];
    for _ in 0..256 {
        large.write_all(&block).unwrap();
    }
    large.sync_all().unwrap();
    drop(large);
    for i in 0..2048 {
        fs::write(base.join(format!("small/{i}.bin")), [0x5a_u8; 16]).unwrap();
    }
    // Same-depth native paths and shared backing inodes avoid /proc descriptor
    // lookup overhead or different cached source bytes biasing the comparison.
    let native = temp.path().join("bare");
    fs::create_dir(&native).unwrap();
    fs::create_dir(native.join("small")).unwrap();
    fs::hard_link(base.join("large.bin"), native.join("large.bin")).unwrap();
    for i in 0..2048 {
        fs::hard_link(
            base.join(format!("small/{i}.bin")),
            native.join(format!("small/{i}.bin")),
        )
        .unwrap();
    }
    let manifest = ProjectionManifest {
        version: MANIFEST_VERSION,
        session_id: "performance-fixture".into(),
        mount_token: "private-fixture".into(),
        base_root: base.clone(),
        mod_root: mods,
        output_root: output,
        entries: vec![],
        writable_roots: vec![],
        policy: None,
        diagnostics: None,
    };
    let projection = ProjectionFs::new(manifest).unwrap();
    let session = fuser::spawn_mount2(
        projection,
        &base,
        &[
            MountOption::FSName("lgmod:performance-fixture:private-fixture".into()),
            MountOption::DefaultPermissions,
        ],
    )
    .unwrap();
    lgmfs::mountinfo::verify_lgm_mount(&base, "performance-fixture", "private-fixture").unwrap();
    // Warm both views; no machine-wide cache flushing or privileged operation.
    sequential(&native);
    sequential(&base);
    lookups(&native);
    lookups(&base);
    let mut rows = vec![];
    for pair in 0..5 {
        let (ns, ps, nl, pl) = if pair % 2 == 0 {
            (
                sequential(&native),
                sequential(&base),
                lookups(&native),
                lookups(&base),
            )
        } else {
            let ps = sequential(&base);
            let ns = sequential(&native);
            let pl = lookups(&base);
            let nl = lookups(&native);
            (ns, ps, nl, pl)
        };
        rows.push(serde_json::json!({"pair": pair+1, "nativeSequentialSeconds": ns, "projectedSequentialSeconds": ps, "nativeLookupSeconds": nl, "projectedLookupSeconds": pl}));
    }
    session.join();
    let loss = |native: &str, projected: &str| {
        100.0
            * (1.0
                - median(rows.iter().map(|r| r[native].as_f64().unwrap()).collect())
                    / median(
                        rows.iter()
                            .map(|r| r[projected].as_f64().unwrap())
                            .collect(),
                    ))
    };
    let sequential_loss = loss("nativeSequentialSeconds", "projectedSequentialSeconds");
    let lookup_loss = loss("nativeLookupSeconds", "projectedLookupSeconds");
    println!("{}", serde_json::to_string_pretty(&serde_json::json!({"cache": "warm, no global cache flush", "pairs": rows, "sequentialThroughputLossPercent": sequential_loss, "lookupThroughputLossPercent": lookup_loss, "budgetPercent": 15, "passed": sequential_loss <= 15.0 && lookup_loss <= 15.0})).unwrap());
    assert!(
        sequential_loss <= 15.0 && lookup_loss <= 15.0,
        "FUSE throughput exceeds the plan's 15% budget"
    );
}

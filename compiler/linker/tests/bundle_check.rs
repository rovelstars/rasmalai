use std::process::Command;

fn has(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[test]
fn bundle_matches_ar_layout() {
    if !has("cc") || !has("ar") || !has("ranlib") || !has("nm") {
        return;
    }
    let dir = std::env::temp_dir().join(format!("rnx-bundle-check-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mk = |name: &str, sym: &str| {
        let src = dir.join(format!("{name}.c"));
        std::fs::write(&src, format!("int {sym}(void) {{ return 1; }}\n")).unwrap();
        let obj = dir.join(format!("{name}.o"));
        let st = Command::new("cc")
            .args(["-c", src.to_str().unwrap(), "-o", obj.to_str().unwrap()])
            .status()
            .unwrap();
        assert!(st.success());
        std::fs::read(&obj).unwrap()
    };
    let user = mk("user", "user_fn");
    let b_obj = mk("bbb", "bbb_fn");
    let a_obj = mk("aaa_long_member_name", "aaa_fn");
    let mut rt: Vec<u8> = Vec::new();
    rt.extend_from_slice(b"!<arch>\n");
    let mut add = |buf: &mut Vec<u8>, name_field: &str, bytes: &[u8]| {
        let mut hdr = name_field.to_string();
        while hdr.len() < 16 {
            hdr.push(' ');
        }
        buf.extend_from_slice(hdr.as_bytes());
        buf.extend_from_slice(b"0           ");
        buf.extend_from_slice(b"0     0     100644  ");
        buf.extend_from_slice(format!("{:<10}", bytes.len()).as_bytes());
        buf.extend_from_slice(b"`\n");
        buf.extend_from_slice(bytes);
        if bytes.len() % 2 == 1 {
            buf.push(b'\n');
        }
    };
    add(&mut rt, "//", b"aaa_long_member_name/\n");
    add(&mut rt, "bbb/", &b_obj);
    add(&mut rt, "/0", &a_obj);
    let out_path = dir.join("libout.a");
    linker::bundle_static_library(&user, &rt, &out_path).unwrap();
    let listing = Command::new("ar").arg("t").arg(&out_path).output().unwrap();
    assert!(listing.status.success(), "ar t failed");
    let names: Vec<String> = String::from_utf8_lossy(&listing.stdout)
        .lines()
        .map(|s| s.trim().to_string())
        .collect();
    assert_eq!(names, vec!["user.o", "aaa_long_member_name", "bbb"]);
    let nm = Command::new("nm").arg(&out_path).output().unwrap();
    assert!(nm.status.success(), "nm failed");
    let text = String::from_utf8_lossy(&nm.stdout).to_string();
    for sym in ["user_fn", "aaa_fn", "bbb_fn"] {
        assert!(text.contains(sym), "nm output missing {sym}: {text}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

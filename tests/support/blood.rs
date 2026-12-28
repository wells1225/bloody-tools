use super::{Fixture, frames, profile, trace};
use serde_json::json;
use std::{env, fs, io, path::Path, time::Duration};

pub(super) fn peer() {
    #[cfg(windows)]
    assert!(super::hidden_console_with(std::process::id()));
    let cwd = env::current_dir().unwrap();
    for name in ["HOME", "TEMP", "USERPROFILE"] {
        assert!(same_file::is_same_file(env::var_os(name).unwrap(), &cwd).unwrap());
    }
    for key in ["PATH", "NODE_COMPILE_CACHE", "BRISK_PRIVATE_MARKER_TEST"] {
        assert!(env::var_os(key).is_none());
    }
    fs::write("scratch", "example").unwrap();
    let args = env::args().skip(1).collect::<Vec<_>>();
    assert!(args.starts_with(&["--parallel=1".into(), "-S".into(), "2M".into()]));
    match args.last().unwrap().as_str() {
        "-h" => std::thread::sleep(Duration::from_secs(9)),
        "-V" => println!("{}", "x".repeat(150_000)),
        _ => {
            let contents = io::read_to_string(io::stdin()).unwrap();
            assert_eq!(&args[3..], ["-n", "-b", "-k2,2", "-r", "-u"]);
            let events = fs::read_to_string(contents.trim()).unwrap();
            assert_eq!(events, "start\necho\nstop\n");
            print!("{}", cwd.display());
        }
    }
}

pub(super) fn test() {
    let f = Fixture::new();
    profile(&f);
    let tools = f.0.path().join("tools with spaces");
    fs::create_dir(&tools).unwrap();
    fs::copy(
        env::current_exe().unwrap(),
        tools.join(format!("bsort{}", env::consts::EXE_SUFFIX)),
    )
    .unwrap();
    f.file("event path", f.0.path().join("events").to_str().unwrap());
    f.file("large", vec![b'a'; 1024 * 1024]);
    let echo = json!({"tool":"demo__echo"});
    let input = [
        echo.clone(),
        json!({"tool":"sort","args":{"path":"event path","field":2,"order":"number","reverse":true,"unique":true}}),
        json!({"tool":"sort","args":{"path":"large","order":"version","bytes":1}}),
        json!({"tool":"sort","args":{"path":"large","order":"size"}}),
        json!({"tool":"csv","args":{"path":"large"}}),
        echo,
    ].iter().map(|r| format!("{r}\n")).collect::<String>();
    let out = f.run(
        &[
            "--blood",
            tools.to_str().unwrap(),
            "--catalog",
            "catalog.json",
            "rpc",
        ],
        input.as_bytes(),
    );
    assert!(out.status.success(), "{out:?}");
    let results = frames(&out.stdout);
    assert_eq!(results.len(), 6);
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["ok"], true, "{}", results[1]);
    assert!(!Path::new(results[1]["data"].as_str().unwrap()).exists());
    assert_eq!(results[2]["error"]["code"], "limit");
    assert_eq!(results[3]["error"]["code"], "timeout");
    assert_eq!(results[4]["error"]["code"], "denied");
    assert_eq!(results[5]["ok"], true);
    assert_eq!(trace(&f), "start\necho\nstop\nstart\necho\nstop\n");
}

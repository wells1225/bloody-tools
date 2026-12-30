#[path = "switch/apply.rs"]
mod apply;
#[path = "switch/build.rs"]
mod build;
#[path = "switch/guard.rs"]
mod guard;
#[path = "switch/list.rs"]
mod list;
#[path = "switch/peer.rs"]
mod peer;
#[allow(dead_code)]
#[path = "support/sandbox.rs"]
mod sandbox;

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--peer") {
        return peer::run();
    }
    list::run();
    println!("ok: the list and every reason to stay");
    guard::run();
    println!("ok: rules, hooks and managed settings");
    build::run();
    println!("ok: keys, catalog and the test of the new entry");
    apply::run();
    println!("ok: apply, conflicts and undo");
}

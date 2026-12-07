fn main() {
    assert!(std::env::current_dir().unwrap().ends_with("worker"));
    println!("Tanzanite bundled worker is running");
    loop {
        std::thread::park();
    }
}

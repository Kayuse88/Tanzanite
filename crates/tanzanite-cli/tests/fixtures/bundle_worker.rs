fn main() {
    assert!(std::env::current_dir().unwrap().ends_with("worker"));
    println!("Tanzanite bundled worker is running");
    #[cfg(unix)]
    for line in std::io::stdin().lines() {
        println!("received {}", line.unwrap());
    }
    loop {
        std::thread::park();
    }
}

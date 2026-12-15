fn main() {
    // A new or a removed migration builds the application again, the tenant migrations too.
    println!("cargo::rerun-if-changed=database/migrations");
}

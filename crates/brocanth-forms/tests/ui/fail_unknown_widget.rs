#[derive(zod::Entry, brocanth_forms::Form)]
pub struct Signup {
    #[form(widget = "slider")]
    pub age: i64,
}

fn main() {}

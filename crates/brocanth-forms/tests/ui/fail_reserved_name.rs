#[derive(zod::Entry, brocanth_forms::Form)]
pub struct Signup {
    #[name("_form")]
    pub form: String,
}

fn main() {}

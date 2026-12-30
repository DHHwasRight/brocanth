use brocanth_forms::Form;

#[derive(zod::Entry, Form)]
pub struct Signup {
    pub handle: String,
}

fn main() {
    let form = Signup::blank();
    assert_eq!(form.handle().name, "handle");
}

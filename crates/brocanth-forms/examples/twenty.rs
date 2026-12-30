//! A 20-field struct, for the compile time the README records. `twenty`
//! derives `Entry` and `Form`; `twenty_entry_only` derives `Entry` alone.

#[derive(zod::Entry, brocanth_forms::Form)]
#[allow(dead_code)]
struct Twenty {
    #[text(min = 1, max = 80)]
    text_0: String,
    #[int(min = 0, max = 1000)]
    number_1: i64,
    flag_2: bool,
    note_3: Option<String>,
    #[text(email)]
    email_4: String,
    #[text(min = 1, max = 80)]
    text_5: String,
    #[int(min = 0, max = 1000)]
    number_6: i64,
    flag_7: bool,
    note_8: Option<String>,
    #[text(email)]
    email_9: String,
    #[text(min = 1, max = 80)]
    text_10: String,
    #[int(min = 0, max = 1000)]
    number_11: i64,
    flag_12: bool,
    note_13: Option<String>,
    #[text(email)]
    email_14: String,
    #[text(min = 1, max = 80)]
    text_15: String,
    #[int(min = 0, max = 1000)]
    number_16: i64,
    flag_17: bool,
    note_18: Option<String>,
    #[text(email)]
    email_19: String,
}

fn main() {
    let form = <Twenty as brocanth_forms::Form>::blank();
    println!("{} fields", form.view().fields.len());
}

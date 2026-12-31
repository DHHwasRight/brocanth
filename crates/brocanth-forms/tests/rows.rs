//! Phase 3: a nested struct and repeated rows, read through the entrance's
//! form path (`Entrance::form_input`), drawn by the plain components, and
//! driven through `brocanth_test::Form` as a browser does.

#![allow(missing_docs)]

use brocanth_forms::views::AutoForm;
use brocanth_forms::{submitted, Form, FormView, Lock, Submitted, Widget};
use brocanth_input::Entrance;
use brocanth_test::{Form as PageForm, Html};
use rsx::Template as _;
use zod::{Entry, Input};

fn same_city(address: &Address) -> bool {
    address.city != "Nowhere"
}

#[derive(Entry, Form, Clone, PartialEq, Debug)]
#[entry(rule = same_city, says = "No one lives in Nowhere")]
pub struct Address {
    #[text(min = 1, max = 80)]
    #[label("Street")]
    pub street: String,
    #[text(min = 1, max = 40)]
    #[label("City")]
    pub city: String,
}

#[derive(Entry, Form, Clone, PartialEq, Debug)]
pub struct Line {
    #[text(min = 1, max = 40)]
    #[label("Product")]
    pub product: String,
    #[int(min = 1, max = 99)]
    #[label("Quantity")]
    pub qty: i64,
    #[label("Gift wrap")]
    pub gift: bool,
}

#[derive(Entry, Form, Clone, PartialEq, Debug)]
#[form(submit = "Place the order")]
pub struct Order {
    #[text(min = 1, max = 80)]
    #[label("Name")]
    pub name: String,
    #[nested]
    #[label("Delivery address")]
    pub address: Address,
    #[list(min = 1, max = 3)]
    #[label("Lines")]
    #[form(rows, extra = 1, row = "Line")]
    pub lines: Vec<Line>,
}

fn order() -> Order {
    Order {
        name: "Ada".into(),
        address: Address {
            street: "12 Analytical Row".into(),
            city: "London".into(),
        },
        lines: vec![
            Line {
                product: "Pen".into(),
                qty: 2,
                gift: false,
            },
            Line {
                product: "Ink".into(),
                qty: 1,
                gift: true,
            },
        ],
    }
}

/// The body as `ctx.form` reads it: the entrance's form path.
fn body(text: &str) -> Input {
    Entrance::new(
        Some("application/x-www-form-urlencoded"),
        "",
        text.as_bytes(),
    )
    .form_input()
    .unwrap_or_else(|why| panic!("{why}"))
}

fn read(text: &str) -> Submitted<Order> {
    submitted::<Order>(body(text))
}

const ADDRESS: &str = "name=Ada&address.street=12+Analytical+Row&address.city=London";

fn markup(form: &FormView<Order>) -> Html {
    Html::new(
        AutoForm { form: form.view() }
            .render_to_string()
            .expect("renders"),
    )
}

fn page_form(form: &FormView<Order>) -> PageForm {
    PageForm::from_page(&markup(&form.clone().at("/order")), "/order", "/order")
}

fn refused(read: Submitted<Order>) -> FormView<Order> {
    match read {
        Submitted::Refused(form) => form,
        other => panic!("refused, got {other:?}"),
    }
}

fn changed(read: Submitted<Order>) -> FormView<Order> {
    match read {
        Submitted::Changed(form) => form,
        other => panic!("changed, got {other:?}"),
    }
}

fn names(form: &PageForm) -> Vec<String> {
    form.values().into_iter().map(|(name, _)| name).collect()
}

#[test]
fn a_nested_struct_and_rows_are_named_by_their_paths() {
    let blank = Order::blank();
    assert_eq!(blank.address().view().widget, Widget::Nested);
    assert_eq!(blank.address().city().name, "address.city");
    assert_eq!(blank.address().city().id, "f-address-city");
    let lines = blank.lines();
    assert_eq!(lines.view().widget, Widget::Rows);
    assert_eq!(lines.len(), 1, "one extra row");
    assert_eq!(lines.rows()[0].qty().name, "lines.0.qty");
    assert_eq!(lines.rows()[0].view().label, "Line 1");

    let page = markup(&blank);
    let legends: Vec<String> = page.tags("legend").iter().map(|l| l.text()).collect();
    assert_eq!(legends, ["Delivery address", "Lines", "Line 1"]);
    assert!(page.button("Add line").is_some());
    assert!(page.button("Remove line 1").is_some());
    let form = page_form(&blank);
    assert_eq!(
        names(&form),
        [
            "name",
            "address.street",
            "address.city",
            "lines.0.product",
            "lines.0.qty"
        ],
        "an unticked box sends nothing; a blank extra row is not kept"
    );
}

#[test]
fn a_good_order_reads_and_its_blank_extra_row_is_dropped() {
    let text = format!("{ADDRESS}&lines.0.product=Pen&lines.0.qty=2&lines.1.product=&lines.1.qty=");
    let Submitted::Good(order) = read(&text) else {
        panic!("good")
    };
    assert_eq!(order.address.city, "London");
    assert_eq!(order.lines.len(), 1);
    assert_eq!(order.lines[0].qty, 2);
}

#[test]
fn an_error_stays_on_its_row_after_a_gap_closes() {
    // Row 1 is blank and dropped; row 3 (a gap at 2) becomes row 1, and
    // its text and its message both move with it (FB34).
    let text = format!(
        "{ADDRESS}&lines.0.product=Pen&lines.0.qty=2\
         &lines.1.product=&lines.1.qty=\
         &lines.3.product=Ink&lines.3.qty=12a"
    );
    let form = refused(read(&text));
    let rows = form.lines().rows();
    assert_eq!(rows.len(), 3, "two rows and the extra one");
    assert_eq!(rows[0].qty().value(), "2");
    assert!(rows[0].qty().errors.is_empty());
    assert_eq!(rows[1].product().value(), "Ink");
    assert_eq!(rows[1].qty().value(), "12a", "as typed");
    assert_eq!(rows[1].qty().errors, ["Enter a whole number"]);
    assert!(rows[2].qty().value().is_empty() && rows[2].qty().errors.is_empty());

    let page = markup(&form);
    assert_eq!(page.field_errors("lines.1.qty"), ["Enter a whole number"]);
    assert!(page.field_errors("lines.0.qty").is_empty());
    assert_eq!(
        page.error_summary(),
        [(
            "Line 2, Quantity: Enter a whole number".to_string(),
            "f-lines-1-qty".to_string()
        )]
    );
}

#[test]
fn add_appends_a_blank_row_and_runs_no_rule() {
    let page = page_form(&Order::blank()).fill("lines.0.product", "Pen");
    let sent = page.submit_with("Add line");
    let text = String::from_utf8(sent.body_bytes().to_vec()).unwrap();
    assert!(text.contains("_form=add%3Alines"), "{text}");
    let form = changed(read(&text));
    assert!(!form.view().has_errors(), "no rule ran");
    let rows = form.lines().rows();
    assert_eq!(rows.len(), 2, "the row as typed and one more");
    assert_eq!(rows[0].product().value(), "Pen");
    assert!(rows[1].product().value().is_empty());
}

#[test]
fn add_is_not_drawn_at_the_cap_and_a_forged_add_adds_nothing() {
    let text = format!("{ADDRESS}&lines.0.qty=1&lines.1.qty=1&lines.2.qty=1&_form=add%3Alines");
    let form = changed(read(&text));
    assert_eq!(form.lines().len(), 3, "the cap is 3");
    assert!(!form.lines().view().can_add());
    assert!(markup(&form).button("Add line").is_none());
}

#[test]
fn remove_drops_its_row_and_moves_the_later_ones_up() {
    let text = format!(
        "{ADDRESS}&lines.0.product=Pen&lines.0.qty=x\
         &lines.1.product=Ink&lines.1.qty=1&_form=remove%3Alines.0"
    );
    let form = changed(read(&text));
    let rows = form.lines().rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].product().value(), "Ink");
    assert_eq!(rows[0].product().name, "lines.0.product");
}

#[test]
fn a_button_that_names_no_rows_field_reads_as_a_submit() {
    for button in [
        "add",
        "add%3Aname",
        "remove%3Alines",
        "remove%3Alines.x",
        "add%3Aaddress",
    ] {
        let text = format!("{ADDRESS}&lines.0.product=Pen&lines.0.qty=2&_form={button}");
        assert!(matches!(read(&text), Submitted::Good(_)), "{button}");
    }
}

#[test]
fn enter_submits_the_form_and_not_the_first_remove_button() {
    let form = page_form(&Order::edit(&order()));
    let sent = form.submit();
    let text = String::from_utf8(sent.body_bytes().to_vec()).unwrap();
    assert!(!text.contains("_form"), "{text}");
    let Submitted::Good(back) = read(&text) else {
        panic!("good: {text}")
    };
    assert_eq!(back, order());
}

#[test]
fn a_cleared_edit_row_is_kept_and_refused_not_deleted() {
    // An edit form's rows are kept (FB56): clearing one does not delete
    // it; its remove button does.
    let form = page_form(&Order::edit(&order()))
        .fill("lines.1.product", "")
        .fill("lines.1.qty", "")
        .uncheck("lines.1.gift");
    let text = String::from_utf8(form.submit().body_bytes().to_vec()).unwrap();
    assert!(text.contains("lines.1._kept=1"), "{text}");
    let refused = refused(read(&text));
    let rows = refused.lines().rows();
    assert_eq!(rows.len(), 3, "two kept rows and the extra one");
    assert!(rows[1].view().kept);
    assert_eq!(rows[1].product().errors, ["Enter a value"]);
    assert!(!rows[2].view().kept, "the extra row is not kept");

    let removed = page_form(&Order::edit(&order())).submit_with("Remove line 2");
    let text = String::from_utf8(removed.body_bytes().to_vec()).unwrap();
    assert_eq!(
        changed(read(&text)).lines().len(),
        2,
        "one row and the extra one"
    );
}

#[test]
fn a_nested_structs_own_rule_shows_under_its_legend() {
    let text =
        "name=Ada&address.street=1+Road&address.city=Nowhere&lines.0.product=Pen&lines.0.qty=1";
    let form = refused(read(text));
    assert_eq!(form.address().view().errors, ["No one lives in Nowhere"]);
    assert!(form.address().city().errors.is_empty());
    let page = markup(&form);
    assert_eq!(page.field_errors("address"), ["No one lives in Nowhere"]);
    let fieldset = page
        .tags("fieldset")
        .into_iter()
        .find(|f| f.attr("data-field") == Some("address"))
        .expect("the address fieldset");
    assert!(fieldset.html().text().contains("No one lives in Nowhere"));
    assert_eq!(
        page.error_summary(),
        [(
            "Delivery address: No one lives in Nowhere".to_string(),
            "f-address-street".to_string()
        )],
        "the link reaches the group's first control"
    );
}

#[test]
fn a_missing_nested_field_and_a_row_count_are_refused_beside_their_fields() {
    let form = refused(read("name=Ada&address.street=1+Road&address.city="));
    assert_eq!(form.address().city().errors, ["Enter a value"]);
    assert_eq!(
        form.lines().view().errors,
        ["Choose at least 1"],
        "the list's min"
    );
    assert_eq!(form.lines().len(), 1, "an extra row to fill");

    let four = format!(
        "{ADDRESS}&lines.0.qty=1&lines.0.product=a&lines.1.qty=1&lines.1.product=a\
         &lines.2.qty=1&lines.2.product=a&lines.3.qty=1&lines.3.product=a"
    );
    let form = refused(read(&four));
    assert_eq!(
        form.lines().view().errors,
        ["Choose at most 3"],
        "zod's too_big, a 422"
    );
    assert_eq!(form.lines().len(), 4, "no extra row past the cap");
}

#[test]
fn an_index_alone_under_a_nested_struct_is_a_wrong_type() {
    let form = refused(read("name=Ada&address.0=x&lines.0.product=a&lines.0.qty=1"));
    assert_eq!(form.address().view().errors.len(), 1, "{:?}", form.view());
}

#[test]
fn a_nested_order_survives_a_round_trip() {
    brocanth_forms::testing::round_trip(&order());
}

#[test]
fn a_json_body_reads_the_same_struct() {
    let json = br#"{"name": "Ada", "address": {"street": "1 Road", "city": "Paris"},
                    "lines": [{"product": "Pen", "qty": 2, "gift": false}]}"#;
    let input = Entrance::new(Some("application/json"), "", json)
        .form_input()
        .unwrap();
    let Submitted::Good(order) = submitted::<Order>(input) else {
        panic!("good")
    };
    assert_eq!(order.lines[0].qty, 2);
}

#[test]
fn refused_after_names_a_row_by_its_path() {
    let input = body(&format!(
        "{ADDRESS}&lines.0.product=Pen&lines.0.qty=2&lines.1.product=&lines.1.qty=\
         &lines.2.product=Ink&lines.2.qty=1"
    ));
    let form = Order::refused_after(&input, [("lines.1.product", "Out of stock")]);
    let rows = form.lines().rows();
    assert_eq!(
        rows[1].product().value(),
        "Ink",
        "the blank row is dropped as the read did"
    );
    assert_eq!(rows[1].product().errors, ["Out of stock"]);
}

#[test]
fn a_locked_rows_field_draws_no_button_and_ignores_one() {
    let current = order();
    let lock = Lock::from_fn(|column| column != "lines", &current);
    let form = Order::edit(&current).lock(&lock);
    let page = markup(&form);
    assert!(page.button("Add line").is_none());
    assert!(page.button("Remove line 1").is_none());
    assert!(page.field("lines.0.qty").is_none(), "an output, no control");
    let outputs: Vec<String> = page.tags("output").iter().map(|o| o.text()).collect();
    assert!(outputs.contains(&"Pen".to_string()), "{outputs:?}");

    let text = format!("{ADDRESS}&_form=add%3Alines");
    let Submitted::Good(order) = brocanth_forms::submitted_locked::<Order>(body(&text), &lock)
    else {
        panic!("the button is ignored and the rows come from the lock")
    };
    assert_eq!(order.lines, current.lines);
}

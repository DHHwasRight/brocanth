// The shipped form components: plain semantic markup, no class, and
// `data-` hooks a stylesheet can select (§10 Q9, as T27 for tables). Each
// draws one part of a `View`; `AutoForm` draws them all. Every value is
// escaped on the way out.
//
// The order inside a field is GOV.UK's: label, help, error, control. The
// error element has no `role`: the summary carries the only
// `role="alert"`, so a screen reader announces a refused form once.

use crate::view::{Control, FieldView, View};

/// The `<form>` tag, with the chrome the author never types: `method`,
/// `action`, `enctype` for a file, `novalidate`, the CSRF field and the
/// method override (FB9).
pub fn Form(form: &View, children: Element) -> Element {
    <form { ...form.form_attrs() }>
        for (name, value) in form.chrome() {
            <input type="hidden" name={name} value={value} />
        }
        {children}
    </form>
}

/// The error summary at the top (the GOV.UK pattern): a heading and one
/// link per message to its field. `tabindex="-1"` so dp-mutate can move
/// the focus to it after a refused `dp-post` swap, and `autofocus` so a
/// refused page that loads whole (no script) puts the focus there too, as
/// GOV.UK's script does. It is drawn only on a refused form, so a first
/// visit never jumps. Nothing when the form has no message.
pub fn ErrorSummary(form: &View) -> Element {
    if form.has_errors() {
        <div data-error-summary role="alert" tabindex="-1" aria-labelledby={form.summary_title_id()} autofocus>
            <h2 id={form.summary_title_id()}>{&form.summary_title}</h2>
            <ul>
                for item in form.summary() {
                    <li>
                        if let Some(href) = &item.href {
                            <a href={href}>{&item.text}</a>
                        } else {
                            {&item.text}
                        }
                    </li>
                }
            </ul>
        </div>
    }
}

/// One field: its label, help, error and control.
///
/// A locked field (FB32) is an `<output>` with the value as text and no
/// name, so it posts nothing; a locked field the subject may not read is
/// not drawn at all.
pub fn Field(field: &FieldView) -> Element {
    match field.control() {
        Control::Withheld => {}
        Control::Output => {
            <div data-field={&field.name} data-locked>
                <label for={&field.id}>{&field.label}</label>
                <FieldHelp field={field} />
                <FieldError field={field} />
                <output { ...field.attrs() }>{field.shown()}</output>
            </div>
        }
        Control::Hidden => {
            <input { ...field.attrs() } />
        }
        Control::Checkbox => {
            <div data-field={&field.name}>
                <input { ...field.attrs() } />
                <label for={&field.id}>{&field.label}</label>
                <FieldHelp field={field} />
                <FieldError field={field} />
            </div>
        }
        Control::Group => {
            <fieldset data-field={&field.name} { ...field.attrs() }>
                <legend>{&field.label}</legend>
                <FieldHelp field={field} />
                <FieldError field={field} />
                for option in field.options() {
                    <div data-option>
                        <input { ...option.attrs() } />
                        <label for={&option.id}>{&option.label}</label>
                    </div>
                }
            </fieldset>
        }
        Control::Textarea => {
            <div data-field={&field.name}>
                <label for={&field.id}>{&field.label}</label>
                <FieldHelp field={field} />
                <FieldError field={field} />
                <textarea { ...field.attrs() }>{"\n"}{field.value()}</textarea>
            </div>
        }
        Control::Select => {
            <div data-field={&field.name}>
                <label for={&field.id}>{&field.label}</label>
                <FieldHelp field={field} />
                <FieldError field={field} />
                <select { ...field.attrs() }>
                    for option in field.options() {
                        <option { ...option.attrs() }>{&option.label}</option>
                    }
                </select>
            </div>
        }
        Control::Input => {
            <div data-field={&field.name}>
                <label for={&field.id}>{&field.label}</label>
                <FieldHelp field={field} />
                <FieldError field={field} />
                <input { ...field.attrs() } />
            </div>
        }
    }
}

/// The help line, `{id}-help`, when the field has one.
pub fn FieldHelp(field: &FieldView) -> Element {
    if let Some(help) = &field.help {
        <p id={field.help_id()} data-field-help>{help}</p>
    }
}

/// The messages, `{id}-error`, when the field has one. No `role`: the
/// summary announces.
pub fn FieldError(field: &FieldView) -> Element {
    if field.is_invalid() {
        <div id={field.error_id()} data-field-error>
            for message in &field.errors {
                <p>{message}</p>
            }
        </div>
    }
}

/// Every field of the form, in order.
pub fn Fields(form: &View) -> Element {
    for field in &form.fields {
        <Field field={field} />
    }
}

/// The submit button.
pub fn Submit(form: &View) -> Element {
    <button type="submit">{&form.submit}</button>
}

/// The whole form: the tag, the summary, every field and the button.
pub fn AutoForm(form: &View) -> Element {
    <Form form={form}>
        <ErrorSummary form={form} />
        <Fields form={form} />
        <Submit form={form} />
    </Form>
}

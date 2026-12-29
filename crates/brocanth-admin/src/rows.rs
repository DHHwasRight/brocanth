//! Row-level authorisation: every data path goes through the entity's policy.
//!
//! PLAN.md §12 item 9, *"the admin against row-level policies"*.
//! [`crate::policy`] asks *may this person open this screen*. This module asks
//! the question PLAN.md §9 is about: *which rows*. Both must say yes.
//!
//! # The four positions, as the admin uses them
//!
//! | screen | rule | how it is applied |
//! |---|---|---|
//! | list, and its count | [`Policy::list`] | `condition()` goes into the `WHERE` clause of the page **and** of the count, so the total and the pages describe one set |
//! | detail | [`Policy::view`] | one-row guarded select: `WHERE pk = ? AND <condition>` |
//! | edit form, delete confirmation | [`Policy::update`], [`Policy::delete`] | the same guarded select, with that rule |
//! | update, delete | [`Policy::update`], [`Policy::delete`] | an admission, then a [`Verified`](brocanth_policy::Verified) whose condition guards the write; zero rows is `409` |
//! | create | [`Policy::create`] | only [`Pred::Always`](brocanth_policy::Pred::Always) is accepted; see below |
//! | form fields | [`Policy::writable_on_create`] on the create form, [`Policy::writable`] on the edit form, an inline row and an action | a field the mask refuses is drawn read-only, and a POST that sends one is `403` before any row is read |
//! | foreign-key labels and pickers | the **target** model's view and list rules | a label or a choice the subject may not see is not shown |
//! | every column of every screen | [`Policy::readable`] | a column the mask refuses is not drawn, not sorted, filtered, searched or counted by, and its value is taken out of each row the source returns; a mask that refuses the primary key shuts every rule (docs/tanstack.md T126–T130) |
//!
//! The status codes are `brocanth-resource`'s, for that crate's reasons:
//! a rule that is [`Pred::Never`](brocanth_policy::Pred::Never) is `403` and reads no row; a row that is
//! absent or refused is `404`, one answer for both; a guarded write that
//! changed nothing is `409`; a field the mask refuses is `403`.
//!
//! # The assertion
//!
//! PLAN.md §12: *"a build of `brocanth-resource` with no policy registered
//! must not compile"*. The admin makes the same claim. [`AdminResource`] has
//! an associated type `Policy` with no default, bound to this entity and this
//! subject. An impl that omits it is `error[E0046]`, an impl that names a
//! type which is not a policy is an unsatisfied bound, and a policy for
//! another entity does not compile either. `tests/ui/` holds the cases.
//!
//! # A model with no resource is denied
//!
//! The admin discovers models from the data source, so a model can exist
//! with no [`AdminResource`] registered. Such a model answers `403` to every
//! screen and is not in the index or the navigation. That is the
//! [`DenyAll`](crate::policy::DenyAll) argument again: a default is what
//! everyone's first deploy runs.
//!
//! [`AdminConfig::unscoped_rows_unsafe_for_development`](crate::AdminConfig::unscoped_rows_unsafe_for_development)
//! turns that off for every model without a resource. Its name is the
//! warning.
//!
//! # Who the subject is
//!
//! The admin's [`Principal`] is a `&dyn Any` the application attached.
//! [`AdminResource::subject`] turns it into the policy's subject, and the
//! default downcasts. A principal that is not the subject type — anonymous,
//! or another type — is a subject nobody can describe, and every rule for it
//! is [`Pred::Never`](brocanth_policy::Pred::Never).
//!
//! # Create
//!
//! A create rule other than [`Pred::Always`](brocanth_policy::Pred::Always) or [`Pred::Never`](brocanth_policy::Pred::Never) is refused
//! with `403`. Deciding a conditional create rule needs the proposed row as
//! a one-row CTE (`brocanth_resource::sql::create_admission`), and that needs
//! typed values the admin's string-keyed form does not have yet. Refusing is
//! the safe half of that gap; the docs list it as open.

use std::sync::Arc;

use brocanth_policy::{
    Column, CompileError, Condition, Denied, Dialect, Entity, EntityPred, FieldMask, MaskViolation,
    Policy, Value as PolicyValue,
};

use crate::data::Scope;
use crate::model::PrimaryKey;
use crate::policy::Principal;

/// One model of the admin, its entity, and the policy over its rows.
///
/// ```
/// use brocanth_admin::rows::AdminResource;
/// use brocanth_admin::policy::Principal;
/// use brocanth_policy::{Bound, Column, Dialect, Entity, EntityPred, FieldMask, Ident, Policy, Pred};
///
/// #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
/// pub enum PostColumn { Id, AuthorId, Title }
/// impl Column for PostColumn {
///     const ALL: &'static [Self] = &[Self::Id, Self::AuthorId, Self::Title];
///     fn name(&self) -> &'static str {
///         match self { Self::Id => "id", Self::AuthorId => "author_id", Self::Title => "title" }
///     }
/// }
/// pub struct Post;
/// impl Entity for Post {
///     type Column = PostColumn;
///     const TABLE: Ident = Ident::must("post");
///     const PRIMARY_KEY: Self::Column = PostColumn::Id;
/// }
///
/// /// Whatever the application's middleware attached to the request.
/// pub struct Staff { id: i64 }
///
/// pub struct OwnPosts;
/// impl Policy for OwnPosts {
///     type Entity = Post;
///     type Subject = Staff;
///     fn list(&self, who: &Staff) -> EntityPred<Post> {
///         Pred::eq(PostColumn::AuthorId, who.id)
///     }
///     fn update(&self, who: &Staff) -> EntityPred<Post> {
///         self.list(who)
///     }
///     fn writable(&self, _: &Staff) -> FieldMask<PostColumn> {
///         FieldMask::only([PostColumn::Title])
///     }
/// }
///
/// pub struct Posts;
/// impl AdminResource for Posts {
///     type Entity = Post;
///     type Subject = Staff;
///     type Policy = OwnPosts;
///     const MODEL: &'static str = "post";
///     const DIALECT: Dialect = Dialect::Postgres;
///     fn policy(&self) -> &OwnPosts { &OwnPosts }
/// }
///
/// let config = brocanth_admin::AdminConfig::new().resource(Posts);
/// # let _ = config;
/// ```
pub trait AdminResource: Send + Sync + 'static {
    /// The table.
    type Entity: Entity;

    /// Whoever is asking, as the policy knows them.
    type Subject: 'static;

    /// **The rules. No default: an admin resource without one does not
    /// compile.** Bound to this entity and this subject, so a policy for
    /// another table does not compile either.
    type Policy: Policy<Entity = Self::Entity, Subject = Self::Subject>;

    /// The model key this resource governs: the slug in the admin's URLs.
    const MODEL: &'static str;

    /// Which SQL the policy is compiled for. It must match the data source.
    const DIALECT: Dialect = Dialect::Postgres;

    /// The rules.
    fn policy(&self) -> &Self::Policy;

    /// The subject behind a principal, or `None` when there is none.
    ///
    /// `None` makes every rule [`Pred::Never`](brocanth_policy::Pred::Never). The default downcasts, which
    /// is right when the application attaches the subject type itself.
    fn subject<'a>(&self, principal: &Principal<'a>) -> Option<&'a Self::Subject> {
        principal.downcast::<Self::Subject>()
    }

    /// The primary key as the policy's value.
    ///
    /// It goes into the witness the admission produces. The default reads a
    /// single-column key as an integer when it is one, and as text otherwise.
    fn key_value(&self, key: &PrimaryKey) -> PolicyValue {
        // The stored value, not the URL form, which is percent-encoded.
        let text = match key.parts() {
            [(_, value)] => value.clone(),
            _ => key.to_segment(),
        };
        match text.parse::<i64>() {
            Ok(n) => PolicyValue::Int(n),
            Err(_) => PolicyValue::Text(text),
        }
    }
}

/// Which rule a screen asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowAction {
    /// [`Policy::list`].
    List,
    /// [`Policy::view`].
    View,
    /// [`Policy::create`].
    Create,
    /// [`Policy::update`].
    Update,
    /// [`Policy::delete`].
    Delete,
}

/// A rule, compiled for one subject.
#[derive(Debug)]
pub(crate) enum Gate {
    /// [`Pred::Never`](brocanth_policy::Pred::Never), no subject, or no resource. `403`, and no row is read.
    Shut,
    /// No row rule applies: the unsafe development switch.
    Unscoped,
    /// `AND` this into the `WHERE` clause.
    Where {
        condition: Condition,
        /// The predicate was [`Pred::Always`](brocanth_policy::Pred::Always).
        always: bool,
    },
}

impl Gate {
    /// The scope a data source is handed, or `None` when the gate is shut.
    pub(crate) fn scope(&self) -> Option<Scope<'_>> {
        match self {
            Gate::Shut => None,
            Gate::Unscoped => Some(Scope::Unscoped),
            Gate::Where { condition, .. } => Some(Scope::Where(condition)),
        }
    }

    pub(crate) fn is_shut(&self) -> bool {
        matches!(self, Gate::Shut)
    }

    /// Admits every row: unscoped, or [`Pred::Always`](brocanth_policy::Pred::Always).
    pub(crate) fn admits_everything(&self) -> bool {
        matches!(self, Gate::Unscoped | Gate::Where { always: true, .. })
    }
}

/// An admission for one row, before its answer.
///
/// The admin runs the guarded select with [`Pending::scope`] and passes the
/// row count to [`Pending::resolve`], which is the only way to get a
/// [`Guard`].
pub(crate) struct Pending {
    condition: Option<Condition>,
    resolve: Box<dyn FnOnce(usize) -> Result<Guard, Denied> + Send>,
}

impl Pending {
    fn unscoped() -> Pending {
        Pending {
            condition: None,
            resolve: Box::new(|rows| match rows {
                0 => Err(Denied::NotAuthorised),
                _ => Ok(Guard { condition: None }),
            }),
        }
    }

    pub(crate) fn scope(&self) -> Scope<'_> {
        match &self.condition {
            None => Scope::Unscoped,
            Some(condition) => Scope::Where(condition),
        }
    }

    /// Zero rows is [`Denied::NotAuthorised`].
    pub(crate) fn resolve(self, rows: usize) -> Result<Guard, Denied> {
        (self.resolve)(rows)
    }
}

/// The condition a [`brocanth_policy::Verified`] carried, on its way into the
/// write.
///
/// Not `Clone`, no public constructor, and [`Guard::applied`] takes it by
/// value: one admission guards one write.
pub(crate) struct Guard {
    condition: Option<Condition>,
}

impl Guard {
    pub(crate) fn scope(&self) -> Scope<'_> {
        match &self.condition {
            None => Scope::Unscoped,
            Some(condition) => Scope::Where(condition),
        }
    }

    /// Zero rows changed is [`Denied::RaceLost`], never success.
    pub(crate) fn applied(self, rows: u64) -> Result<u64, Denied> {
        match rows {
            0 => Err(Denied::RaceLost),
            n => Ok(n),
        }
    }
}

/// An [`AdminResource`] with its types erased, so the admin can hold one per
/// model.
pub(crate) trait RowRules: Send + Sync {
    fn model(&self) -> &'static str;
    fn table(&self) -> &'static str;
    fn gate(&self, principal: &Principal<'_>, action: RowAction) -> Result<Gate, CompileError>;
    /// `None` when the rule is [`Pred::Never`](brocanth_policy::Pred::Never) or there is no subject.
    fn admission(
        &self,
        principal: &Principal<'_>,
        action: RowAction,
        key: &PrimaryKey,
    ) -> Result<Option<Pending>, CompileError>;
    /// Whether the subject may write this column. An unknown name is not.
    fn writable(&self, principal: &Principal<'_>, write: Write, column: &str) -> bool;
    /// The columns the read mask refuses this principal. Every column when
    /// there is no subject.
    fn hidden(&self, principal: &Principal<'_>) -> Unreadable;
    /// The columns another page may not show this principal of a record
    /// of this model: [`RowRules::hidden`], or every column when the mask
    /// refuses the key, since the key names the record (T127, T131).
    fn unseen(&self, principal: &Principal<'_>) -> Unreadable;
    /// The mask for `write`, checked against the names a request sent.
    fn check(
        &self,
        principal: &Principal<'_>,
        write: Write,
        sent: &[&str],
    ) -> Result<(), MaskViolation>;
}

/// The columns of one model that the read mask refuses one person
/// ([`Policy::readable`]), by name, as a row and a request spell them.
///
/// The mask is over the entity's columns. A name the entity does not
/// declare is refused when the mask is `only` or `deny_all`, and permitted
/// when it is `all` or `except`: the reading a column added later gets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unreadable {
    declared: Vec<&'static str>,
    refused: Vec<&'static str>,
    undeclared: bool,
}

impl Unreadable {
    /// Refuses nothing.
    pub fn none() -> Unreadable {
        Unreadable::default()
    }

    /// Refuses every column: what a page shows a person it knows nothing
    /// about, and the record of a model whose key the mask refuses (T131).
    pub fn all() -> Unreadable {
        Unreadable {
            declared: Vec::new(),
            refused: Vec::new(),
            undeclared: true,
        }
    }

    /// Whether the mask refuses every column, declared or not.
    pub fn hides_all(&self) -> bool {
        self.undeclared && self.declared.iter().all(|d| self.refused.contains(d))
    }

    /// Whether the mask refuses the column `name`.
    pub fn hides(&self, name: &str) -> bool {
        match self.declared.contains(&name) {
            true => self.refused.contains(&name),
            false => self.undeclared,
        }
    }

    /// Whether the mask refuses no column at all.
    pub fn is_empty(&self) -> bool {
        self.refused.is_empty() && !self.undeclared
    }
}

/// Which write a field mask is for.
///
/// A create may set a column that an update must not change. The owner
/// column is the usual one: [`Policy::create`] checks the proposed row, and
/// [`Policy::update`] checks only the stored row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Write {
    /// [`Policy::writable_on_create`].
    Create,
    /// [`Policy::writable`].
    Update,
}

struct Typed<R>(R);

impl<R: AdminResource> Typed<R> {
    fn pred(&self, subject: &R::Subject, action: RowAction) -> EntityPred<R::Entity> {
        let policy = self.0.policy();
        match action {
            RowAction::List => policy.list(subject),
            RowAction::View => policy.view(subject),
            RowAction::Create => policy.create(subject),
            RowAction::Update => policy.update(subject),
            RowAction::Delete => policy.delete(subject),
        }
    }

    /// Whether the read mask lets the subject read the primary key. A row
    /// it cannot address is a row it may not touch (T127).
    fn reads_key(&self, subject: &R::Subject) -> bool {
        self.0
            .policy()
            .readable(subject)
            .permits(<R::Entity as Entity>::PRIMARY_KEY)
    }

    fn mask(&self, subject: &R::Subject, write: Write) -> FieldMask<<R::Entity as Entity>::Column> {
        let policy = self.0.policy();
        match write {
            Write::Create => policy.writable_on_create(subject),
            Write::Update => policy.writable(subject),
        }
    }
}

impl<R: AdminResource> RowRules for Typed<R> {
    fn model(&self) -> &'static str {
        R::MODEL
    }

    fn table(&self) -> &'static str {
        <R::Entity as Entity>::TABLE.as_str()
    }

    fn gate(&self, principal: &Principal<'_>, action: RowAction) -> Result<Gate, CompileError> {
        let Some(subject) = self.0.subject(principal) else {
            return Ok(Gate::Shut);
        };
        let pred = self.pred(subject, action);
        if pred.is_never() || !self.reads_key(subject) {
            return Ok(Gate::Shut);
        }
        Ok(Gate::Where {
            always: pred.is_always(),
            condition: pred.condition::<R::Entity>(R::DIALECT)?,
        })
    }

    fn admission(
        &self,
        principal: &Principal<'_>,
        action: RowAction,
        key: &PrimaryKey,
    ) -> Result<Option<Pending>, CompileError> {
        let Some(subject) = self.0.subject(principal) else {
            return Ok(None);
        };
        let pred = self.pred(subject, action);
        if pred.is_never() || !self.reads_key(subject) {
            return Ok(None);
        }
        let admission = pred.admission::<R::Entity>(R::DIALECT, self.0.key_value(key))?;
        let condition = admission.condition().clone();
        Ok(Some(Pending {
            condition: Some(condition),
            resolve: Box::new(move |rows| {
                // `resolve` is the one function that makes a `Verified`, and
                // `release` consumes it. The write that follows is not a
                // statement `brocanth-policy` can build — the data source
                // writes through its ORM so the model's hooks run — so the
                // condition leaves the witness here, by name, and guards
                // that write instead.
                let verified = admission.resolve(rows)?;
                let (_id, condition) = verified.release();
                Ok(Guard {
                    condition: Some(condition),
                })
            }),
        }))
    }

    fn writable(&self, principal: &Principal<'_>, write: Write, column: &str) -> bool {
        let Some(subject) = self.0.subject(principal) else {
            return false;
        };
        let mask = self.mask(subject, write);
        <<R::Entity as Entity>::Column as Column>::ALL
            .iter()
            .find(|c| c.name() == column)
            .is_some_and(|c| mask.permits(*c))
    }

    fn hidden(&self, principal: &Principal<'_>) -> Unreadable {
        let columns = <<R::Entity as Entity>::Column as Column>::ALL;
        let mask = match self.0.subject(principal) {
            Some(subject) => self.0.policy().readable(subject),
            None => FieldMask::deny_all(),
        };
        Unreadable {
            declared: columns.iter().map(Column::name).collect(),
            refused: columns
                .iter()
                .filter(|c| !mask.permits(**c))
                .map(Column::name)
                .collect(),
            // A column the entity does not declare is one the mask cannot
            // name: `only` and `deny_all` refuse it, `all` and `except`
            // permit it, as they would a column added later.
            undeclared: matches!(mask, FieldMask::Only(_) | FieldMask::None),
        }
    }

    fn unseen(&self, principal: &Principal<'_>) -> Unreadable {
        match self.0.subject(principal) {
            Some(subject) if !self.reads_key(subject) => Unreadable::all(),
            _ => self.hidden(principal),
        }
    }

    fn check(
        &self,
        principal: &Principal<'_>,
        write: Write,
        sent: &[&str],
    ) -> Result<(), MaskViolation> {
        let Some(subject) = self.0.subject(principal) else {
            return Err(MaskViolation::Forbidden {
                fields: sent.iter().map(|s| (*s).to_owned()).collect(),
            });
        };
        self.mask(subject, write).check(sent.iter().copied())
    }
}

/// Erases a resource.
pub(crate) fn erase<R: AdminResource>(resource: R) -> Arc<dyn RowRules> {
    Arc::new(Typed(resource))
}

/// What a model's rows are governed by.
#[derive(Clone, Copy)]
pub(crate) enum Rules<'a> {
    /// A registered [`AdminResource`].
    Resource(&'a dyn RowRules),
    /// No resource, and the unsafe development switch is on.
    Unscoped,
    /// No resource. Every rule is [`Pred::Never`](brocanth_policy::Pred::Never).
    Missing,
}

impl Rules<'_> {
    pub(crate) fn gate(
        self,
        principal: &Principal<'_>,
        action: RowAction,
    ) -> Result<Gate, CompileError> {
        match self {
            Rules::Resource(rules) => rules.gate(principal, action),
            Rules::Unscoped => Ok(Gate::Unscoped),
            Rules::Missing => Ok(Gate::Shut),
        }
    }

    pub(crate) fn admission(
        self,
        principal: &Principal<'_>,
        action: RowAction,
        key: &PrimaryKey,
    ) -> Result<Option<Pending>, CompileError> {
        match self {
            Rules::Resource(rules) => rules.admission(principal, action, key),
            Rules::Unscoped => Ok(Some(Pending::unscoped())),
            Rules::Missing => Ok(None),
        }
    }

    pub(crate) fn writable(self, principal: &Principal<'_>, write: Write, column: &str) -> bool {
        match self {
            Rules::Resource(rules) => rules.writable(principal, write, column),
            Rules::Unscoped => true,
            Rules::Missing => false,
        }
    }

    /// The columns the read mask refuses. None without a resource: the
    /// unsafe switch reads every column, and a missing resource shuts every
    /// rule, so no row is read.
    pub(crate) fn hidden(self, principal: &Principal<'_>) -> Unreadable {
        match self {
            Rules::Resource(rules) => rules.hidden(principal),
            Rules::Unscoped | Rules::Missing => Unreadable::none(),
        }
    }

    /// [`RowRules::unseen`]. None without a resource: no policy names a
    /// column to hide.
    pub(crate) fn unseen(self, principal: &Principal<'_>) -> Unreadable {
        match self {
            Rules::Resource(rules) => rules.unseen(principal),
            Rules::Unscoped | Rules::Missing => Unreadable::none(),
        }
    }

    pub(crate) fn check(
        self,
        principal: &Principal<'_>,
        write: Write,
        sent: &[&str],
    ) -> Result<(), MaskViolation> {
        match self {
            Rules::Resource(rules) => rules.check(principal, write, sent),
            Rules::Unscoped => Ok(()),
            Rules::Missing => Err(MaskViolation::Forbidden {
                fields: sent.iter().map(|s| (*s).to_owned()).collect(),
            }),
        }
    }
}

/// The row rules of one configuration, for a data side in another process:
/// the backoffice wire's server (docs/backoffice.md §8, S8).
///
/// The admin compiles the row scope and sends it with each call (D4). A
/// server that runs a call from another process must not run a condition
/// it would not write itself. So it builds the admin's configuration a
/// second time ([`AdminConfig::into_row_check`]), compiles its rules for
/// the principal it resolved, and compares the result with the scope the
/// call carried: the SQL text, the binds and the dialect.
///
/// It also keeps the configuration's [`AdminConfig::user_label`] and
/// [`AdminConfig::journal`], so the server names a write's author and
/// records the write itself (S10).
///
/// [`AdminConfig::into_row_check`]: crate::AdminConfig::into_row_check
/// [`AdminConfig::user_label`]: crate::AdminConfig::user_label
/// [`AdminConfig::journal`]: crate::AdminConfig::journal
pub struct RowCheck {
    rules: Vec<Arc<dyn RowRules>>,
    unscoped: bool,
    label: Option<crate::config::UserLabelFn>,
    journal: Option<Arc<dyn crate::journal::Journal>>,
}

impl std::fmt::Debug for RowCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RowCheck")
            .field(
                "resources",
                &self.rules.iter().map(|r| r.model()).collect::<Vec<_>>(),
            )
            .field("unscoped", &self.unscoped)
            .field("journal", &self.journal.is_some())
            .finish_non_exhaustive()
    }
}

impl RowCheck {
    pub(crate) fn new(
        rules: Vec<Arc<dyn RowRules>>,
        unscoped: bool,
        label: Option<crate::config::UserLabelFn>,
        journal: Option<Arc<dyn crate::journal::Journal>>,
    ) -> RowCheck {
        RowCheck {
            rules,
            unscoped,
            label,
            journal,
        }
    }

    /// A check with no resource, which refuses every scope: what a server
    /// holds until it is given the admin's configuration.
    pub fn refusing() -> RowCheck {
        RowCheck::new(Vec::new(), false, None, None)
    }

    fn rules(&self, model: &str) -> Rules<'_> {
        match self.rules.iter().find(|rules| rules.model() == model) {
            Some(rules) => Rules::Resource(rules.as_ref()),
            None if self.unscoped => Rules::Unscoped,
            None => Rules::Missing,
        }
    }

    /// Whether `sent` is a scope this configuration compiles for
    /// `principal` on `model`: the gate of one of `gates`, or the admission
    /// of one of `admissions` for `key`. A shut rule admits no scope.
    ///
    /// # Errors
    ///
    /// A rule that does not compile.
    pub fn admits(
        &self,
        principal: &Principal<'_>,
        model: &str,
        gates: &[RowAction],
        admissions: &[RowAction],
        key: Option<&PrimaryKey>,
        sent: Scope<'_>,
    ) -> Result<bool, CompileError> {
        let rules = self.rules(model);
        for action in gates {
            if let Some(scope) = rules.gate(principal, *action)?.scope() {
                if same(scope, sent) {
                    return Ok(true);
                }
            }
        }
        let Some(key) = key else {
            return Ok(false);
        };
        for action in admissions {
            if let Some(pending) = rules.admission(principal, *action, key)? {
                if same(pending.scope(), sent) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Whether the create rule admits every row for `principal`: the only
    /// create rule the admin writes through (see the module's doc).
    ///
    /// # Errors
    ///
    /// A rule that does not compile.
    pub fn admits_create(
        &self,
        principal: &Principal<'_>,
        model: &str,
    ) -> Result<bool, CompileError> {
        Ok(self
            .rules(model)
            .gate(principal, RowAction::Create)?
            .admits_everything())
    }

    /// The columns of `model` the read mask refuses `principal`
    /// ([`Policy::readable`]). A server that answers a call from another
    /// process takes them out of each row it sends, and refuses a search,
    /// a filter or a sort that names one (docs/tanstack.md T129).
    pub fn hidden(&self, principal: &Principal<'_>, model: &str) -> Unreadable {
        self.rules(model).hidden(principal)
    }

    /// The columns of `table` (as the database spells it) that a page
    /// about its records, such as the history, may not show `principal`:
    /// those the read mask refuses, or every column when it refuses the
    /// key (docs/tanstack.md T131). None for a table no resource governs.
    pub fn unseen(&self, principal: &Principal<'_>, table: &str) -> Unreadable {
        match self.rules.iter().find(|rules| rules.table() == table) {
            Some(rules) => rules.unseen(principal),
            None => Unreadable::none(),
        }
    }

    /// Whether a model with no resource reads every row here: the
    /// configuration called
    /// [`unscoped_rows_unsafe_for_development`](crate::AdminConfig::unscoped_rows_unsafe_for_development).
    pub fn is_unscoped(&self) -> bool {
        self.unscoped
    }

    /// Who `principal` is, as the configuration's
    /// [`user_label`](crate::AdminConfig::user_label) names them.
    pub fn label(&self, principal: &Principal<'_>) -> Option<String> {
        self.label.as_ref().and_then(|label| label(principal))
    }

    /// The configuration's journal, when it has one.
    pub fn journal(&self) -> Option<&Arc<dyn crate::journal::Journal>> {
        self.journal.as_ref()
    }
}

/// Two scopes are one when both are unscoped, or when both carry the same
/// SQL text, binds and dialect.
fn same(expected: Scope<'_>, sent: Scope<'_>) -> bool {
    match (expected, sent) {
        (Scope::Unscoped, Scope::Unscoped) => true,
        (Scope::Where(expected), Scope::Where(sent)) => expected == sent,
        _ => false,
    }
}

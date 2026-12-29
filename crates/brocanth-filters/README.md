# brocanth-filters

`brocanth-filters` reads typed list filters and a sort from the query
string, and turns them into a `brocanth-policy` predicate. The predicate is
ANDed with the policy's list rule and compiled once, so the filters go into
the `WHERE` of the count and of the page. A list never drops rows after it
has read a page.

It is django-filter's idea with the parser removed. Each name in the query
string is looked up in a declaration the application wrote, over the
entity's own column enum. A name that is not declared names no column. A
value is parsed into the column's kind before it becomes a bind parameter.

## Getting started

In a generated project (it needs `policy`):

```text
brocanth create my-app --with policy,filters
brocanth add filters
```

The module adds `ctx.filters(&declared)` to the context: it parses the
query string and answers a refused value with a 400 and a `help:` line.

By hand:

```toml
[dependencies]
brocanth-filters = { git = "https://github.com/DHHwasRight/brocanth.git" }
```

## Declare, parse, compile

```rust
use brocanth_filters::{Direction, Filters};
use brocanth_policy::{Column, Dialect, Entity, Ident, Pred};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PostColumn { Id, Status, Score }

impl Column for PostColumn {
    const ALL: &'static [Self] = &[Self::Id, Self::Status, Self::Score];
    fn name(&self) -> &'static str {
        match self { Self::Id => "id", Self::Status => "status", Self::Score => "score" }
    }
}

struct Post;
impl Entity for Post {
    type Column = PostColumn;
    const TABLE: Ident = Ident::must("posts");
    const PRIMARY_KEY: PostColumn = PostColumn::Id;
}

let filters = Filters::new()
    .choice("status", PostColumn::Status, &["draft", "published"])
    .int("score", PostColumn::Score)
    .sort("score", PostColumn::Score)
    .default_sort("id", PostColumn::Id, Direction::Ascending);

let applied = filters.parse("status=published&score__ge=5&sort=-score&page=2").unwrap();

// The policy's list rule. A filter narrows it and never widens it.
let rule = Pred::eq(PostColumn::Score, 7_i64).or(Pred::gt(PostColumn::Score, 3_i64));
let condition = applied.condition::<Post>(rule, Dialect::Postgres).unwrap();
assert_eq!(
    condition.sql(),
    r#"(("posts"."score" = $1) OR ("posts"."score" > $2)) AND ("posts"."score" >= $3) AND ("posts"."status" = $4)"#
);
assert_eq!(
    applied.order_by::<Post>(PostColumn::Id).unwrap(),
    r#""posts"."score" DESC, "posts"."id" DESC"#
);
```

Give the count and the page the same condition, so the total counts the
rows the pages show. `page` is not a filter: `brocanth-pagination` reads
it, and its links keep every filter.

A value the declaration refuses is an error, not an ignored filter:

```rust
# use brocanth_filters::Filters;
# #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] enum C { Status }
# impl brocanth_policy::Column for C { const ALL: &'static [Self] = &[C::Status]; fn name(&self) -> &'static str { "status" } }
let filters = Filters::new().choice("status", C::Status, &["draft", "published"]);
let error = filters.parse("status=archived").unwrap_err().to_string();
assert!(error.contains("one of draft, published"));
assert!(error.contains("help:"));
```

## The query string

| Key | Means | Kinds |
|---|---|---|
| `name=v` | equal; repeated, it is `IN` (a group of checkboxes) | all but date, datetime |
| `name__ne=v` | not equal, null-safe: a row with no value is kept | int, float, text, choice |
| `name__lt`, `__le`, `__gt`, `__ge` | compared | int, float, date, datetime |
| `name__in=a,b` | one of | int, float, text, choice |
| `name__null=true` | absent; `false` for present | after `.nullable()` |
| `sort=name`, `sort=-name` | ordered, smallest or largest first | declared with `.sort()` |

An empty value is no filter, because a GET form sends `status=` for a
select left on "any". `name__in=,` names no value, so it is no filter too.
A name that is not declared is left alone, because `page`, `q` and other
keys share the query string. One filter takes at most 100 values
(`MAX_VALUES`); more is a 400, because each value is a bind and PostgreSQL
refuses more than 65535. A text value with a NUL byte is a 400, because
PostgreSQL refuses it. `sort=+name` is `sort=name`.

### Dates

`.date(name, column)` and `.datetime(name, column)` filter a `timestamptz`
column. A date is `2026-12-29`; a date-time is `2026-12-29T14:30` (what
`<input type="datetime-local">` sends) or `2026-12-29T14:30:15`. Both are
read in UTC. A value names a span (its day, minute or second), and each
lookup compares with the span: `__ge` and `__le` keep it, `__gt` and `__lt`
leave it out. So `at__ge=2026-12-01&at__le=2026-12-31` is all of
December, both days included, and `at__lt=2027-01-01` says the same end.
Any other value, an offset (`Z`, `+01:00`) or a day not in the calendar
(`2026-02-30`) is a 400 with a `help:` line, as for the other kinds.

`.sql_date(name, column)` filters a SQL `date` column. It reads the same
`YYYY-MM-DD`, allows the same lookups and refuses the same values, but the
value binds as a `date` (`Value::Date`) and each lookup compares day with
day: `due__ge=2026-12-01` is `due >= '2026-12-01'`, `due__le=2026-12-31`
is `due <= '2026-12-31'`. No time zone plays a part. Declare the type the
column has: `.date` binds a `timestamptz`, and PostgreSQL then casts a
`date` column in the session's `TimeZone`.

## Decisions

- **No expression language.** PocketBase parses a filter string, and a
  misspelled field in a negated filter becomes `NULL`, then access
  (PLAN.md §9). Here a key is looked up in a declaration, and the result is
  a `Pred` over the column enum. There is nothing to misspell into.
- **ANDed, never alone.** `Applied::condition` takes the rule as an
  argument, so compiling the filters without it means writing it out.
- **A refused value is a 400.** Ignoring it answers a different question
  than the one that was asked, and the list then shows rows the user did
  not ask for.
- **`__ne` is null-safe.** "Not draft" keeps the rows with no status,
  which is what a person who asks for it means. SQL's `<>` drops them.
- **No `contains`.** A word inside a text column is a search. It needs an
  index to be fast, and `brocanth-search` builds one. A `LIKE` filter here
  would scan the table on every page.
- **The sort ends with the primary key.** `Applied::order_by` and
  `Applied::keyset` add it, so two pages never share a row and a keyset
  page has a total order.
- **A sort column is `NOT NULL`.** A row with a `NULL` sort key matches
  no keyset comparison, so it shows on the first page and on no later one.
  `.sort()` on a column whose filter is `.nullable()` panics.
- **Dates are read in UTC.** One URL names the same rows for every
  viewer, and the server needs no time zone database. A date compares
  with a `timestamptz` instant, so the session's `TimeZone` changes
  nothing. A SQL `date` column is not a kind `brocanth-policy` binds; give
  the list a `timestamptz` column.
- **A filter name has no `__`.** `__` separates the name from the
  lookup, so `created__at` could never match. `.field()` panics.

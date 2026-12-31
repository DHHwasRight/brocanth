mod post {
    use brocanth_model::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "post")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i32,
        pub title: String,
        pub published: bool,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

// `summary` is not a column of the post: the build fails on the field,
// and rustc lists the model's fields.
#[derive(zod::Entry, brocanth_forms::Form)]
#[form(model = post::Entity)]
pub struct PostForm {
    pub title: String,
    pub summary: String,
}

fn main() {}

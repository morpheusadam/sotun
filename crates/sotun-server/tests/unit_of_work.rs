//! D-UOW-1: `sotun_engine::unit` is one transaction: all or nothing, refused writes can be
//! handled inside it, and events wait for the commit.
mod common;

use common::{Harness, skip, uniq};
use serde_json::{Value, json};
use sotun_kernel::{Ctx, Event};
use sotun_store::{Access, ModelRef, Query, Record, StoreHandle};
use sotun_types::{Door, Error, Principal, Result};

struct T {
    h: Harness,
    ctx: Ctx,
    store: std::sync::Arc<StoreHandle>,
    m: ModelRef,
}

async fn setup(tag: &str) -> Option<T> {
    let Some(h) = Harness::new().await else {
        skip(tag);
        return None;
    };
    let a = h.actor(tag).await;
    let p = Principal {
        user_id: Some(a.user_id),
        tenant_id: Some(a.tenant_id),
        roles: vec!["owner".into()],
        ..Default::default()
    };
    let ctx = Ctx::new(&h.state.kernel, p, Door::Internal);
    let store = ctx.resource::<StoreHandle>().expect("store");
    Some(T {
        h,
        ctx,
        store,
        m: ModelRef::new("shop", "customer"),
    })
}

impl T {
    async fn create(&self, email: &str) -> Result<Record> {
        let Value::Object(r) = json!({ "name": "c", "email": email }) else {
            unreachable!()
        };
        let fields: Record = r.into_iter().collect();
        self.store
            .create(
                &self.ctx.principal,
                &self.m,
                &fields,
                &Access::new(Door::Internal),
            )
            .await
    }
    async fn count(&self) -> usize {
        self.store
            .list(
                &self.ctx.principal,
                &self.m,
                &Query::default(),
                &Access::new(Door::Internal),
            )
            .await
            .expect("list")
            .items
            .len()
    }
}

fn email() -> String {
    format!("{}@example.com", uniq())
}

#[tokio::test]
async fn ok_commits_everything_once() {
    let Some(t) = setup("uow-ok").await else {
        return;
    };
    let inside = sotun_engine::unit(&t.ctx, async {
        t.create(&email()).await?;
        t.create(&email()).await?;
        // the unit reads its own writes; another task does not see them yet
        let own = t.count().await;
        let (h, p, m) = (t.store.clone(), t.ctx.principal.clone(), t.m.clone());
        let other = tokio::spawn(async move {
            h.list(&p, &m, &Query::default(), &Access::new(Door::Internal))
                .await
                .map(|p| p.items.len())
        })
        .await
        .expect("join")?;
        Ok((own, other))
    })
    .await
    .expect("unit");
    assert_eq!(inside, (2, 0));
    assert_eq!(t.count().await, 2);
    drop(t.h);
}

#[tokio::test]
async fn err_rolls_back_and_drops_events() {
    let Some(t) = setup("uow-err").await else {
        return;
    };
    let mut events = t.h.state.kernel.subscribe();
    let out: Result<()> = sotun_engine::unit(&t.ctx, async {
        t.create(&email()).await?;
        t.ctx
            .kernel()
            .emit(&t.ctx, Event::new("shop.test", None, json!({})));
        Err(Error::conflict("test.no"))
    })
    .await;
    assert_eq!(out.expect_err("refused").code, "test.no");
    assert_eq!(t.count().await, 0);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn a_refused_write_does_not_poison_the_unit() {
    let Some(t) = setup("uow-dup").await else {
        return;
    };
    let taken = email();
    sotun_engine::unit(&t.ctx, async {
        t.create(&taken).await?;
        let dup = t.create(&taken).await.expect_err("unique email");
        assert!(dup.code.starts_with("conflict"), "{}", dup.code);
        t.create(&email()).await?;
        Ok(())
    })
    .await
    .expect("unit");
    assert_eq!(t.count().await, 2);
}

#[tokio::test]
async fn a_nested_unit_is_a_savepoint() {
    let Some(t) = setup("uow-nest").await else {
        return;
    };
    sotun_engine::unit(&t.ctx, async {
        t.create(&email()).await?;
        let inner: Result<()> = sotun_engine::unit(&t.ctx, async {
            t.create(&email()).await?;
            Err(Error::conflict("test.inner"))
        })
        .await;
        assert!(inner.is_err());
        Ok(())
    })
    .await
    .expect("unit");
    assert_eq!(t.count().await, 1);
}

#[tokio::test]
async fn two_live_transactions_in_one_unit_are_an_error() {
    let Some(t) = setup("uow-two").await else {
        return;
    };
    sotun_engine::unit(&t.ctx, async {
        let pool = t.ctx.resource::<sqlx::PgPool>()?;
        let held = sotun_db::begin(&pool, &t.ctx.principal).await?;
        assert!(sotun_db::begin(&pool, &t.ctx.principal).await.is_err());
        drop(held);
        // the dropped savepoint rolls back and the unit goes on
        t.create(&email()).await?;
        Ok(())
    })
    .await
    .expect("unit");
    assert_eq!(t.count().await, 1);
}

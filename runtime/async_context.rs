use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

static NEXT_ASYNC_RUNTIME_ID: AtomicUsize = AtomicUsize::new(1);
static NEXT_ASYNC_LOCAL_STORAGE_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static EXECUTION_SCOPE_STACK: RefCell<Vec<AsyncContextSnapshot>> = RefCell::new(Vec::new());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AsyncContextDomain {
    MainThread,
    VThread(usize),
    NeutralHost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsyncResourceKind {
    Bootstrap,
    VThreadTask,
    QueueMicrotask,
    PromiseReaction,
    AwaitContinuation,
    Timer,
    Immediate,
    IoHandle,
    NativeAsyncResource,
    MailboxReceive,
    NeutralHostCallback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsyncHookEventKind {
    Init,
    Before,
    After,
    Destroy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsyncHookEvent {
    pub kind: AsyncHookEventKind,
    pub async_id: u64,
    pub trigger_async_id: u64,
    pub resource_kind: AsyncResourceKind,
    pub home_domain: AsyncContextDomain,
}

#[derive(Clone)]
pub struct AsyncContextValue {
    inner: Arc<dyn Any + Send + Sync>,
}

impl AsyncContextValue {
    pub fn owned<T>(value: T) -> Self
    where
        T: Send + Sync + 'static,
    {
        Self {
            inner: Arc::new(value),
        }
    }

    pub fn shared<T>(value: Arc<T>) -> Self
    where
        T: Send + Sync + 'static,
    {
        Self {
            inner: Arc::new(value),
        }
    }

    pub fn downcast_ref<T>(&self) -> Option<&T>
    where
        T: 'static,
    {
        self.inner.downcast_ref::<T>()
    }

    pub fn downcast_shared<T>(&self) -> Option<Arc<T>>
    where
        T: Send + Sync + 'static,
    {
        self.inner.downcast_ref::<Arc<T>>().map(Arc::clone)
    }
}

impl fmt::Debug for AsyncContextValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AsyncContextValue(..)")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsyncLocalStorageKey {
    id: u64,
}

impl AsyncLocalStorageKey {
    pub fn new() -> Self {
        Self {
            id: NEXT_ASYNC_LOCAL_STORAGE_ID.fetch_add(1, Ordering::Relaxed),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }
}

impl Default for AsyncLocalStorageKey {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
pub struct AsyncContextRuntime {
    inner: Arc<AsyncContextRuntimeInner>,
}

impl AsyncContextRuntime {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(AsyncContextRuntimeInner {
                runtime_id: NEXT_ASYNC_RUNTIME_ID.fetch_add(1, Ordering::Relaxed),
                next_async_id: AtomicU64::new(1),
                hook_events: Mutex::new(Vec::new()),
            }),
        }
    }

    pub fn runtime_id(&self) -> usize {
        self.inner.runtime_id
    }

    pub fn current_snapshot(&self) -> Option<AsyncContextSnapshot> {
        EXECUTION_SCOPE_STACK.with(|stack| {
            stack
                .borrow()
                .iter()
                .rev()
                .find(|snapshot| snapshot.runtime_id() == self.runtime_id())
                .cloned()
        })
    }

    pub fn execution_async_id(&self) -> u64 {
        self.current_snapshot()
            .map_or(0, |snapshot| snapshot.async_id())
    }

    pub fn trigger_async_id(&self) -> u64 {
        self.current_snapshot()
            .map_or(0, |snapshot| snapshot.trigger_async_id())
    }

    pub fn get_store(&self, key: &AsyncLocalStorageKey) -> Option<AsyncContextValue> {
        let snapshot = self.current_snapshot()?;
        snapshot.lookup(key.id())
    }

    pub fn run_with_binding<R>(
        &self,
        key: &AsyncLocalStorageKey,
        value: AsyncContextValue,
        callback: impl FnOnce() -> R,
    ) -> R {
        let current = self
            .current_snapshot()
            .expect("run_with_binding requires an installed async execution scope");
        let derived = current.with_binding(key.id(), value);
        self.with_snapshot(derived, callback)
    }

    pub fn enter_bootstrap_scope<R>(
        &self,
        home_domain: AsyncContextDomain,
        callback: impl FnOnce() -> R,
    ) -> R {
        let snapshot = self.root_snapshot(home_domain, AsyncResourceKind::Bootstrap);
        self.with_snapshot(snapshot, callback)
    }

    pub fn create_resource(
        &self,
        resource_kind: AsyncResourceKind,
        home_domain: AsyncContextDomain,
    ) -> AsyncResourceHandle {
        let snapshot = self.child_snapshot(resource_kind, home_domain);
        self.record_event(AsyncHookEventKind::Init, &snapshot);
        AsyncResourceHandle {
            runtime: self.clone(),
            snapshot,
            destroyed: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn take_hook_events(&self) -> Vec<AsyncHookEvent> {
        let mut events = self
            .inner
            .hook_events
            .lock()
            .expect("async hook event mutex poisoned");
        std::mem::take(&mut *events)
    }

    fn root_snapshot(
        &self,
        home_domain: AsyncContextDomain,
        resource_kind: AsyncResourceKind,
    ) -> AsyncContextSnapshot {
        AsyncContextSnapshot::new(
            self.inner.clone(),
            None,
            None,
            home_domain,
            self.inner.next_async_id.fetch_add(1, Ordering::Relaxed),
            0,
            resource_kind,
        )
    }

    fn child_snapshot(
        &self,
        resource_kind: AsyncResourceKind,
        home_domain: AsyncContextDomain,
    ) -> AsyncContextSnapshot {
        let parent = self.current_snapshot();
        let bindings = parent.as_ref().and_then(|snapshot| snapshot.bindings());
        let trigger_async_id = parent.as_ref().map_or(0, AsyncContextSnapshot::async_id);
        AsyncContextSnapshot::new(
            self.inner.clone(),
            parent,
            bindings,
            home_domain,
            self.inner.next_async_id.fetch_add(1, Ordering::Relaxed),
            trigger_async_id,
            resource_kind,
        )
    }

    fn record_event(&self, kind: AsyncHookEventKind, snapshot: &AsyncContextSnapshot) {
        let mut events = self
            .inner
            .hook_events
            .lock()
            .expect("async hook event mutex poisoned");
        events.push(AsyncHookEvent {
            kind,
            async_id: snapshot.async_id(),
            trigger_async_id: snapshot.trigger_async_id(),
            resource_kind: snapshot.resource_kind(),
            home_domain: snapshot.home_domain(),
        });
    }

    fn with_snapshot<R>(&self, snapshot: AsyncContextSnapshot, callback: impl FnOnce() -> R) -> R {
        let _guard = SnapshotScopeGuard::new(snapshot);
        callback()
    }
}

impl Default for AsyncContextRuntime {
    fn default() -> Self {
        Self::new()
    }
}

struct AsyncContextRuntimeInner {
    runtime_id: usize,
    next_async_id: AtomicU64,
    hook_events: Mutex<Vec<AsyncHookEvent>>,
}

#[derive(Clone, Debug)]
pub struct AsyncContextSnapshot {
    inner: Arc<AsyncContextSnapshotInner>,
}

impl AsyncContextSnapshot {
    fn new(
        runtime: Arc<AsyncContextRuntimeInner>,
        parent: Option<AsyncContextSnapshot>,
        bindings: Option<Arc<AsyncContextBinding>>,
        home_domain: AsyncContextDomain,
        async_id: u64,
        trigger_async_id: u64,
        resource_kind: AsyncResourceKind,
    ) -> Self {
        Self {
            inner: Arc::new(AsyncContextSnapshotInner {
                runtime: Arc::downgrade(&runtime),
                parent,
                bindings,
                home_domain,
                async_id,
                trigger_async_id,
                resource_kind,
            }),
        }
    }

    pub fn async_id(&self) -> u64 {
        self.inner.async_id
    }

    pub fn trigger_async_id(&self) -> u64 {
        self.inner.trigger_async_id
    }

    pub fn resource_kind(&self) -> AsyncResourceKind {
        self.inner.resource_kind
    }

    pub fn home_domain(&self) -> AsyncContextDomain {
        self.inner.home_domain
    }

    pub fn parent(&self) -> Option<AsyncContextSnapshot> {
        self.inner.parent.clone()
    }

    fn runtime_id(&self) -> usize {
        self.inner
            .runtime
            .upgrade()
            .map_or(0, |runtime| runtime.runtime_id)
    }

    fn bindings(&self) -> Option<Arc<AsyncContextBinding>> {
        self.inner.bindings.clone()
    }

    fn with_binding(&self, key_id: u64, value: AsyncContextValue) -> AsyncContextSnapshot {
        AsyncContextSnapshot {
            inner: Arc::new(AsyncContextSnapshotInner {
                runtime: self.inner.runtime.clone(),
                parent: self.inner.parent.clone(),
                bindings: Some(Arc::new(AsyncContextBinding {
                    parent: self.inner.bindings.clone(),
                    key_id,
                    value,
                })),
                home_domain: self.inner.home_domain,
                async_id: self.inner.async_id,
                trigger_async_id: self.inner.trigger_async_id,
                resource_kind: self.inner.resource_kind,
            }),
        }
    }

    fn lookup(&self, key_id: u64) -> Option<AsyncContextValue> {
        let mut cursor = self.inner.bindings.clone();
        while let Some(binding) = cursor {
            if binding.key_id == key_id {
                return Some(binding.value.clone());
            }
            cursor = binding.parent.clone();
        }
        None
    }
}

#[derive(Debug)]
struct AsyncContextSnapshotInner {
    runtime: Weak<AsyncContextRuntimeInner>,
    parent: Option<AsyncContextSnapshot>,
    bindings: Option<Arc<AsyncContextBinding>>,
    home_domain: AsyncContextDomain,
    async_id: u64,
    trigger_async_id: u64,
    resource_kind: AsyncResourceKind,
}

#[derive(Debug)]
struct AsyncContextBinding {
    parent: Option<Arc<AsyncContextBinding>>,
    key_id: u64,
    value: AsyncContextValue,
}

#[derive(Clone)]
pub struct AsyncResourceHandle {
    runtime: AsyncContextRuntime,
    snapshot: AsyncContextSnapshot,
    destroyed: Arc<AtomicBool>,
}

impl AsyncResourceHandle {
    pub fn snapshot(&self) -> AsyncContextSnapshot {
        self.snapshot.clone()
    }

    pub fn run_in_scope<R>(&self, callback: impl FnOnce() -> R) -> R {
        self.runtime
            .record_event(AsyncHookEventKind::Before, &self.snapshot);
        let _guard =
            SnapshotScopeGuard::with_after_event(self.runtime.clone(), self.snapshot.clone());
        callback()
    }

    pub fn destroy(&self) {
        if !self.destroyed.swap(true, Ordering::AcqRel) {
            self.runtime
                .record_event(AsyncHookEventKind::Destroy, &self.snapshot);
        }
    }
}

struct SnapshotScopeGuard {
    runtime: Option<AsyncContextRuntime>,
    snapshot: AsyncContextSnapshot,
    emit_after_event: bool,
}

impl SnapshotScopeGuard {
    fn new(snapshot: AsyncContextSnapshot) -> Self {
        EXECUTION_SCOPE_STACK.with(|stack| stack.borrow_mut().push(snapshot.clone()));
        Self {
            runtime: None,
            snapshot,
            emit_after_event: false,
        }
    }

    fn with_after_event(runtime: AsyncContextRuntime, snapshot: AsyncContextSnapshot) -> Self {
        EXECUTION_SCOPE_STACK.with(|stack| stack.borrow_mut().push(snapshot.clone()));
        Self {
            runtime: Some(runtime),
            snapshot,
            emit_after_event: true,
        }
    }
}

impl Drop for SnapshotScopeGuard {
    fn drop(&mut self) {
        if self.emit_after_event {
            if let Some(runtime) = &self.runtime {
                runtime.record_event(AsyncHookEventKind::After, &self.snapshot);
            }
        }

        EXECUTION_SCOPE_STACK.with(|stack| {
            let mut stack = stack.borrow_mut();
            let popped = stack.pop();
            debug_assert!(
                popped
                    .as_ref()
                    .is_some_and(|snapshot| { Arc::ptr_eq(&snapshot.inner, &self.snapshot.inner) }),
                "async execution scopes must unwind in stack order"
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AsyncContextDomain, AsyncContextRuntime, AsyncContextValue, AsyncHookEventKind,
        AsyncLocalStorageKey, AsyncResourceKind,
    };
    use std::sync::Arc;

    #[test]
    fn bootstrap_scopes_and_binding_overlays_restore_previous_execution_state() {
        let runtime = AsyncContextRuntime::new();
        let key = AsyncLocalStorageKey::new();

        assert_eq!(runtime.execution_async_id(), 0);
        assert!(runtime.get_store(&key).is_none());

        runtime.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
            let bootstrap_async_id = runtime.execution_async_id();
            assert_ne!(bootstrap_async_id, 0);
            assert_eq!(runtime.trigger_async_id(), 0);

            runtime.run_with_binding(
                &key,
                AsyncContextValue::owned(String::from("outer")),
                || {
                    let current = runtime
                        .get_store(&key)
                        .expect("outer binding should be visible");
                    assert_eq!(
                        current.downcast_ref::<String>().map(String::as_str),
                        Some("outer")
                    );
                    assert_eq!(runtime.execution_async_id(), bootstrap_async_id);

                    runtime.run_with_binding(
                        &key,
                        AsyncContextValue::owned(String::from("inner")),
                        || {
                            let current = runtime
                                .get_store(&key)
                                .expect("inner binding should be visible");
                            assert_eq!(
                                current.downcast_ref::<String>().map(String::as_str),
                                Some("inner")
                            );
                            assert_eq!(runtime.execution_async_id(), bootstrap_async_id);
                        },
                    );

                    let restored = runtime
                        .get_store(&key)
                        .expect("outer binding should be restored");
                    assert_eq!(
                        restored.downcast_ref::<String>().map(String::as_str),
                        Some("outer")
                    );
                },
            );

            assert!(runtime.get_store(&key).is_none());
        });

        assert_eq!(runtime.execution_async_id(), 0);
    }

    #[test]
    fn resources_capture_parent_context_and_emit_lifecycle_events_once() {
        let runtime = AsyncContextRuntime::new();
        let key = AsyncLocalStorageKey::new();
        let shared = Arc::new(String::from("shared-store"));

        runtime.enter_bootstrap_scope(AsyncContextDomain::MainThread, || {
            runtime.run_with_binding(&key, AsyncContextValue::shared(shared.clone()), || {
                let parent_async_id = runtime.execution_async_id();
                let resource = runtime.create_resource(
                    AsyncResourceKind::VThreadTask,
                    AsyncContextDomain::VThread(7),
                );
                let snapshot = resource.snapshot();
                assert_eq!(snapshot.trigger_async_id(), parent_async_id);
                assert_eq!(snapshot.resource_kind(), AsyncResourceKind::VThreadTask);
                assert_eq!(snapshot.home_domain(), AsyncContextDomain::VThread(7));

                resource.run_in_scope(|| {
                    assert_eq!(runtime.execution_async_id(), snapshot.async_id());
                    assert_eq!(runtime.trigger_async_id(), parent_async_id);
                    let store = runtime
                        .get_store(&key)
                        .expect("resource should inherit captured binding");
                    let inherited = store
                        .downcast_shared::<String>()
                        .expect("binding should preserve shared identity");
                    assert!(Arc::ptr_eq(&inherited, &shared));
                });

                resource.destroy();
                resource.destroy();

                let events = runtime.take_hook_events();
                let event_kinds = events.iter().map(|event| event.kind).collect::<Vec<_>>();
                assert_eq!(
                    event_kinds,
                    vec![
                        AsyncHookEventKind::Init,
                        AsyncHookEventKind::Before,
                        AsyncHookEventKind::After,
                        AsyncHookEventKind::Destroy,
                    ]
                );
                assert!(
                    events
                        .iter()
                        .all(|event| event.async_id == snapshot.async_id())
                );
                assert!(
                    events
                        .iter()
                        .all(|event| event.trigger_async_id == parent_async_id)
                );
            });
        });
    }
}

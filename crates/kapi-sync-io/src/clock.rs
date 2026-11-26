use kapi_model::Utc;

/// Injectable time source (header `created_at`, the 5 s batching rule).
pub trait Clock: Send + Sync {
    fn now(&self) -> Utc;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> Utc {
        Utc::now()
    }
}

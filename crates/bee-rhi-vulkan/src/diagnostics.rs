use ash::vk;
use std::collections::VecDeque;
use std::ffi::{c_void, CStr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ValidationStatus {
    Disabled,
    Unavailable,
    EnabledWithoutCallback,
    Enabled,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub error: bool,
    pub message: String,
}

#[derive(Default)]
pub struct DiagnosticLog {
    messages: Mutex<VecDeque<Diagnostic>>,
    errors: AtomicU64,
    dropped: AtomicU64,
}

impl DiagnosticLog {
    pub fn messages(&self) -> Vec<Diagnostic> {
        self.messages
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn error_count(&self) -> u64 {
        self.errors.load(Ordering::Relaxed)
    }

    pub fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

pub(crate) unsafe extern "system" fn callback(
    severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    _: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    user: *mut c_void,
) -> vk::Bool32 {
    let Some(log) = (unsafe { user.cast::<DiagnosticLog>().as_ref() }) else {
        return vk::FALSE;
    };
    let error = severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR);
    if error {
        log.errors.fetch_add(1, Ordering::Relaxed);
    }
    let message = unsafe { data.as_ref() }
        .filter(|data| !data.p_message.is_null())
        .map_or_else(
            || "<no Vulkan diagnostic>".to_owned(),
            |data| unsafe {
                CStr::from_ptr(data.p_message)
                    .to_string_lossy()
                    .into_owned()
            },
        );
    let mut messages = log
        .messages
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if messages.len() == 256 {
        messages.pop_front();
        log.dropped.fetch_add(1, Ordering::Relaxed);
    }
    messages.push_back(Diagnostic { error, message });
    vk::FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_error_and_overflow_counts_when_history_fills() {
        let log = DiagnosticLog::default();
        let data = vk::DebugUtilsMessengerCallbackDataEXT::default().message(c"test");
        for _ in 0..300 {
            unsafe {
                callback(
                    vk::DebugUtilsMessageSeverityFlagsEXT::ERROR,
                    vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION,
                    &data,
                    (&raw const log).cast_mut().cast(),
                );
            }
        }
        assert_eq!(log.messages().len(), 256);
        assert_eq!(log.error_count(), 300);
        assert_eq!(log.dropped_count(), 44);
    }
}

use ash::vk;
use std::collections::VecDeque;
use std::ffi::{c_void, CStr};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, TryLockError};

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
    pub severity: DiagnosticSeverity,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiagnosticSeverity {
    Warning,
    Error,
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

    /// 从初值为零的游标增量读取，返回新消息及该游标错过的消息数。
    /// 若回调正在写入则返回 `None`，游标保持不变。
    pub fn try_read(&self, cursor: &mut u64) -> Option<(Vec<Diagnostic>, u64)> {
        let messages = match self.messages.try_lock() {
            Ok(messages) => messages,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        let first = self.dropped_count();
        let missed = first.saturating_sub(*cursor);
        let offset = cursor.saturating_sub(first).min(messages.len() as u64) as usize;
        *cursor = first + messages.len() as u64;
        Some((messages.iter().skip(offset).cloned().collect(), missed))
    }

    fn push(&self, severity: DiagnosticSeverity, message: String) {
        let error = severity == DiagnosticSeverity::Error;
        if error {
            self.errors.fetch_add(1, Ordering::Relaxed);
        }
        let mut messages = self
            .messages
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if messages.len() == 256 {
            messages.pop_front();
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        messages.push_back(Diagnostic { error, severity, message });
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
    let severity = if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR) {
        DiagnosticSeverity::Error
    } else {
        DiagnosticSeverity::Warning
    };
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
    let _ = writeln!(std::io::stderr(), "Vulkan {severity:?}: {message}");
    log.push(severity, message);
    vk::FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_track_severity_and_only_count_their_own_overflow() {
        let log = DiagnosticLog::default();
        let data = vk::DebugUtilsMessengerCallbackDataEXT::default().message(c"test");
        let mut cursor = 0;
        let mut slow_cursor = 0;
        for severity in [
            vk::DebugUtilsMessageSeverityFlagsEXT::WARNING,
            vk::DebugUtilsMessageSeverityFlagsEXT::ERROR,
        ] {
            unsafe {
                callback(
                    severity,
                    vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION,
                    &data,
                    (&raw const log).cast_mut().cast(),
                );
            }
        }
        let (messages, missed) = log.try_read(&mut cursor).unwrap();
        assert_eq!(missed, 0);
        assert_eq!(messages[0].severity, DiagnosticSeverity::Warning);
        assert_eq!(messages[1].severity, DiagnosticSeverity::Error);
        assert!(log.try_read(&mut cursor).unwrap().0.is_empty());
        for index in 0..298 {
            log.push(DiagnosticSeverity::Error, index.to_string());
        }
        for (cursor, expected_missed) in [(&mut cursor, 42), (&mut slow_cursor, 44)] {
            let (messages, missed) = log.try_read(cursor).unwrap();
            assert_eq!(missed, expected_missed);
            assert_eq!(messages.len(), 256);
            assert_eq!(messages[0].message, "42");
            assert!(log.try_read(cursor).unwrap().0.is_empty());
        }
        assert_eq!(log.messages().len(), 256);
        assert_eq!(log.error_count(), 299);
        assert_eq!(log.dropped_count(), 44);
    }
}

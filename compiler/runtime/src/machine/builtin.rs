use super::*;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

static SCHED_TASKS: LazyLock<Mutex<BTreeMap<u64, (i64, Value, u64)>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
static SCHED_BY_ID: LazyLock<Mutex<BTreeMap<i64, u64>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
static SCHED_VALUE_TOKENS: LazyLock<Mutex<BTreeMap<u64, (i64, u64)>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
static NEXT_SCHED_OWNER: AtomicU64 = AtomicU64::new(1);
thread_local! {
    static SCHED_OWNER: Cell<u64> = const { Cell::new(0) };
}

fn sched_owner() -> u64 {
    SCHED_OWNER.with(|owner| {
        let current = owner.get();
        if current != 0 {
            current
        } else {
            let next = NEXT_SCHED_OWNER.fetch_add(1, Ordering::Relaxed);
            owner.set(next);
            next
        }
    })
}

pub(crate) fn begin_sched_job() -> u64 {
    let owner = NEXT_SCHED_OWNER.fetch_add(1, Ordering::Relaxed);
    SCHED_OWNER.with(|current| current.set(owner));
    owner
}

pub(crate) fn end_sched_job(machine: &mut Machine<'_>, owner: u64) {
    cleanup_sched_owner(machine, owner);
    SCHED_OWNER.with(|current| {
        if current.get() == owner {
            current.set(0);
        }
    });
}

fn sched_forget_value_token(token: u64) {
    SCHED_VALUE_TOKENS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&token);
}

fn sched_forget_value_tokens_for_task(machine: &mut Machine<'_>, task: i64) {
    let tokens: Vec<u64> = {
        let mut tokens_by_value = SCHED_VALUE_TOKENS.lock().unwrap_or_else(|e| e.into_inner());
        let tokens: Vec<u64> = tokens_by_value
            .iter()
            .filter_map(|(token, (token_task, _))| (*token_task == task).then_some(*token))
            .collect();
        for token in &tokens {
            tokens_by_value.remove(token);
        }
        tokens
    };
    if tokens.is_empty() {
        return;
    }
    let removed: Vec<Value> = match SCHED_VALUES.lock() {
        Ok(mut values) => tokens
            .iter()
            .filter_map(|token| values.remove(token))
            .collect(),
        Err(_) => Vec::new(),
    };
    for value in removed {
        let _ = machine.drop_value(value);
    }
}

fn cleanup_sched_owner(machine: &mut Machine<'_>, owner: u64) {
    if owner == 0 {
        return;
    }
    loop {
        let mut progress = false;
        for call in crate::native::take_native_calls_for(i64::MAX, owner) {
            progress = true;
            if let Some((task, _, _)) = SCHED_TASKS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&call.box_ptr)
            {
                SCHED_BY_ID
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&task);
            }
            let stored = if !call.raw_int {
                sched_forget_value_token(call.value);
                SCHED_VALUES
                    .lock()
                    .ok()
                    .and_then(|mut values| values.remove(&call.value))
            } else {
                None
            };
            if let Some(value) = stored {
                let _ = machine.drop_value(value);
            }
            unsafe {
                crate::native::rnx_closure_release(call.box_ptr as *mut u8);
                if !call.raw_int {
                    crate::native::rnx_any_release(call.value);
                }
            }
        }
        let pending: Vec<i64> = {
            let mut tasks = SCHED_TASKS.lock().unwrap_or_else(|e| e.into_inner());
            let boxes: Vec<u64> = tasks
                .iter()
                .filter_map(|(box_ptr, (_, _, task_owner))| {
                    (*task_owner == owner).then_some(*box_ptr)
                })
                .collect();
            let mut pending = Vec::new();
            for box_ptr in boxes {
                if let Some((task, _, _)) = tasks.remove(&box_ptr) {
                    pending.push(task);
                }
            }
            pending
        };
        if !pending.is_empty() {
            progress = true;
        }
        for task in pending {
            SCHED_BY_ID
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&task);
            sched_forget_value_tokens_for_task(machine, task);
            unsafe {
                crate::native::__rnx_sched_cancel(task);
            }
        }
        if !progress {
            break;
        }
    }
    let tokens: Vec<u64> = {
        let mut tokens_by_value = SCHED_VALUE_TOKENS.lock().unwrap_or_else(|e| e.into_inner());
        let tokens: Vec<u64> = tokens_by_value
            .iter()
            .filter_map(|(token, (_, token_owner))| (*token_owner == owner).then_some(*token))
            .collect();
        for token in &tokens {
            tokens_by_value.remove(token);
        }
        tokens
    };
    let removed: Vec<Value> = if tokens.is_empty() {
        Vec::new()
    } else {
        match SCHED_VALUES.lock() {
            Ok(mut values) => tokens
                .iter()
                .filter_map(|token| values.remove(token))
                .collect(),
            Err(_) => Vec::new(),
        }
    };
    for value in removed {
        let _ = machine.drop_value(value);
    }
}

static SCHED_VALUES: std::sync::LazyLock<std::sync::Mutex<BTreeMap<u64, Value>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(BTreeMap::new()));
static SCHED_VALUE_TOKEN: AtomicU64 = AtomicU64::new(1);

fn sched_store_value(machine: &mut Machine<'_>, v: &Value) -> u64 {
    let n = SCHED_VALUE_TOKEN.fetch_add(1, Ordering::Relaxed);
    let token = 0x4000_0000_0000_0000u64 | (n << 3);
    machine.retain_value(v);
    match SCHED_VALUES.lock() {
        Ok(mut m) => {
            m.insert(token, v.clone());
        }
        Err(_) => {
            let _ = machine.drop_value(v.clone());
        }
    }
    token
}

fn sched_value_from_raw(raw: u64) -> Value {
    if raw == 0 {
        return Value::Null;
    }
    let tag = unsafe { crate::native::rnx_any_tag(raw) };
    let payload = unsafe { crate::native::rnx_any_unbox(raw) };
    match tag {
        t if t == crate::native::TAG_BOOL as u64 => Value::Bool(payload != 0),
        t if t == crate::native::TAG_FLOAT as u64 => {
            Value::Float(f64::from_bits(payload), lir::instr::FloatKind::Strict)
        }
        t if t == crate::native::TAG_STR as u64 => {
            Value::Str(std::sync::Arc::from(crate::native::native_str(payload as *const u8)))
        }
        _ => Value::Int(payload as i64),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuiltinId {
    Streq,
    Strcmp,
    Assert,
    TestCheck,
    RnxClockMono,
    RnxDevTick,
    RnxBlackBox,
    RnxAnyBox,
    RnxAnyUnbox,
    RnxAnyUnboxHeap,
    RnxAnyReleaseBox,
    RnxAnyRetain,
    RnxArraySyncFromAny,
    RnxCryptoRandomU64,
    RnxCryptoAesGcmEncrypt,
    RnxCryptoAesGcmDecrypt,
    RnxCryptoEd25519Generate,
    RnxCryptoEd25519Public,
    RnxCryptoEd25519Sign,
    RnxCryptoEd25519Verify,
    RnxFileOpen,
    RnxFileClose,
    RnxFileFlush,
    RnxFileSeek,
    RnxFileTell,
    RnxFileLock,
    RnxFileUnlock,
    RnxFileLockErr,
    RnxIoReadLine,
    RnxIoIsTty,
    RnxIoWarnMissingArg,
    RnxIoWinsize,
    RnxIoSetRaw,
    RnxFileFromHandle,
    RnxArenaAlloc,
    RnxArenaDestroy,
    RnxArenaGlobalReset,
    RnxArenaInstallGlobal,
    RnxArenaNew,
    RnxArenaReset,
    RnxArenaGeneration,
    RnxArenaTrack,
    RnxArenaPopTracked,
    RnxBytesAlloc,
    RnxBytesFree,
    RnxBytesLen,
    RnxBytesCap,
    RnxBytesData,
    RnxBytesCopyWithin,
    RnxBytesToArray,
    RnxBytesFromArray,
    RnxBytesReadU8,
    RnxBytesReadI8,
    RnxBytesReadU16le,
    RnxBytesReadU16be,
    RnxBytesReadI16le,
    RnxBytesReadI16be,
    RnxBytesReadU32le,
    RnxBytesReadU32be,
    RnxBytesReadI32le,
    RnxBytesReadI32be,
    RnxBytesReadI64le,
    RnxBytesReadI64be,
    RnxBytesWriteU8,
    RnxBytesWriteU16le,
    RnxBytesWriteU16be,
    RnxBytesWriteU32le,
    RnxBytesWriteU32be,
    RnxBytesWriteU64le,
    RnxBytesWriteU64be,
    RnxBytesReadF32le,
    RnxBytesReadF32be,
    RnxBytesReadF64le,
    RnxBytesReadF64be,
    RnxBytesWriteF32le,
    RnxBytesWriteF32be,
    RnxBytesWriteF64le,
    RnxBytesWriteF64be,
    RnxBytesReadString,
    RnxBytesWriteString,
    RnxFileReadBytes,
    RnxFileWriteBytes,
    RnxFileReadText,
    RnxFileReadTextErr,
    RnxFileWriteText,
    RnxPathExists,
    RnxPathRemove,
    RnxFsExists,
    RnxFsIsFile,
    RnxFsIsDir,
    RnxFsStat,
    RnxFsStatErr,
    RnxFsReadDir,
    RnxFsReadDirErr,
    RnxFsPoolDepth,
    RnxFsGlob,
    RnxFsGlobErr,
    RnxFsReadLink,
    RnxFsReadLinkErr,
    RnxFsCanonicalize,
    RnxFsCanonicalizeErr,
    RnxFsRemove,
    RnxFsRemoveErr,
    RnxFsRemoveAll,
    RnxFsRemoveAllErr,
    RnxFsMkdirErr,
    RnxFsCopyErr,
    RnxFsMoveErr,
    RnxFsRenameErr,
    RnxFsTruncateErr,
    RnxFsChmodErr,
    RnxFsSymlinkErr,
    RnxFsFsyncErr,
    RnxFsReadText,
    RnxFsReadTextErr,
    RnxFsWriteText,
    RnxFsWriteTextErr,
    RnxFsReadBytes,
    RnxFsReadBytesErr,
    RnxFsWriteBytes,
    RnxFsWriteBytesErr,
    RnxFsMmap,
    RnxFsMmapErr,
    RnxFsMmapAnon,
    RnxFsMmapAnonErr,
    RnxFsMmapAddr,
    RnxFsMmapLen,
    RnxFsMmapFlush,
    RnxFsMmapClose,
    RnxEnvArgsCount,
    RnxEnvArgsGet,
    RnxEnvGet,
    RnxEnvHas,
    RnxEnvSet,
    RnxEnvCwd,
    RnxHostVersion,
    RnxEnvExit,
    RnxNetConnectStart,
    RnxNetTakeError,
    RnxNetConnectWait,
    RnxNetRecvOrWait,
    RnxNetSendOrWait,
    RnxNetSendBuf,
    RnxNetRecvArray,
    RnxNetRecvGet,
    RnxNetErrorText,
    RnxNetClose,
    RnxReactorBindConnect,
    RnxReactorBindRecv,
    RnxReactorBindRecvBuf,
    RnxReactorBindSend,
    RnxReactorBindSendBuf,
    RnxReactorBindCancelTask,
    RnxReactorBindAccept,
    RnxReactorBindDns,
    RnxReactorBindHandshake,
    RnxReactorBindTlsRecv,
    RnxReactorBindTlsSend,
    RnxDnsLookupStart,
    RnxDnsLookupWait,
    RnxDnsLookupGet,
    RnxDnsLookupError,
    RnxNetListenerBind,
    RnxNetListenerBindReusePort,
    RnxNetListenerPort,
    RnxNetListenerAcceptStart,
    RnxNetListenerAcceptWait,
    RnxNetListenerClose,
    RnxTlsConnectStart,
    RnxTlsHandshakeStart,
    RnxTlsHandshakeWait,
    RnxTlsRecvOrWait,
    RnxTlsSendOrWait,
    RnxTlsRecvGet,
    RnxTlsErrorText,
    RnxTlsClose,
    RnxProcessPid,
    RnxProcessRemoveEnv,
    RnxProcessAllEnvCount,
    RnxProcessAllEnvGet,
    RnxProcessChdir,
    RnxProcessSpawn,
    RnxProcessRun,
    RnxProcessPidOf,
    RnxProcessWriteStdin,
    RnxProcessReadStdout,
    RnxProcessReadStderr,
    RnxProcessCloseStdin,
    RnxProcessWait,
    RnxProcessTryWait,
    RnxProcessKill,
    RnxProcessTakeStdout,
    RnxProcessTakeStderr,
    RnxProcessExitCode,
    RnxProcessForget,
    RnxOsPlatform,
    RnxOsArch,
    RnxOsHostname,
    RnxOsTmpdir,
    RnxOsHomedir,
    RnxOsCpuCount,
    RnxOsUptime,
    RnxCpuFeatures,
    RnxCpuHas,
    RnxHwRegister,
    RnxHwRegisterCode,
    RnxHwEnable,
    RnxHwDisable,
    RnxHwEnabled,
    RnxHwEnd,
    RnxPortIn,
    RnxPortOut,
    RnxAsmWait,
    RnxAsmPause,
    RnxAsmBarrier,
    RnxSysregRead,
    RnxSysregWrite,
    RnxMsrRead,
    RnxMsrWrite,
    RnxCpuid,
    RnxRdtsc,
    RnxCr3Read,
    RnxCr3Write,
    RnxInvlpg,
    RnxDcCvac,
    RnxIcIvau,
    RnxAsmDsb,
    RnxAsmDmb,
    RnxAsmIsb,
    RnxStringLen,
    RnxStringSlice,
    RnxStringIndexOf,
    RnxStringIndexOfFrom,
    RnxStringTrim,
    RnxStringConcat,
    RnxStringSplit,
    RnxIntToStr,
    RnxUintToStr,
    RnxBoolToStr,
    RnxFloatToStr,
    RnxStringCharCodeAt,
    RnxStringFromCharCode,
    RnxArrayLen,
    RnxArrayPop,
    RnxArraySlice,
    RnxAnyTag,
    RnxObjClass,
    RnxErrorClass,
    RnxErrorUnbox,
    RnxErrorStr,
    RnxErrorRecordMessage,
    RnxErrorRecordLocation,
    RnxErrorRecordBacktrace,
    RnxErrorRecordKind,
    RnxErrorRecordOrigin,
    RnxErrorRecordFrameCount,
    RnxErrorRecordRelease,
    RnxErrorTakeLast,
    RnxAsyncReject,
    RnxNoteType,
    RnxIoPretty,
    RnxAnyToStr,
    RnxEqAnyStr,
    RnxEqAny,
    RnxTypeName,
    RnxTypeofAny,
    RnxMapNew,
    RnxMapSet,
    RnxMapGet,
    RnxMapHas,
    RnxMapDelete,
    RnxMapLen,
    RnxMapClear,
    RnxMapKeys,
    RnxMapValues,
    RnxGmapNew,
    RnxGmapFree,
    RnxGmapSet,
    RnxGmapGet,
    RnxGmapHas,
    RnxGmapDelete,
    RnxGmapLen,
    RnxGmapClear,
    RnxGmapKeys,
    RnxGmapValues,
    RnxGmapNextKey,
    RnxGmapKeyAt,
    RnxRegexCompile,
    RnxRegexError,
    RnxRegexFail,
    RnxRegexFree,
    RnxRegexEscape,
    RnxRegexIsMatch,
    RnxRegexCaptureCount,
    RnxRegexGroupNames,
    RnxRegexGroupIndex,
    RnxRegexCapturesSpans,
    RnxRegexCaptureTexts,
    RnxRegexReplace,
    RnxRegexSplit,
    RnxJsonParse,
    RnxJsonParseErr,
    RnxJsonStringify,
    RnxJsonStringifyInto,
    RnxJsonParseTyped,
    RnxJsonUnwrap,
    RnxSyncAtomicGet,
    RnxSyncAtomicSet,
    RnxSyncAtomicFetchAdd,
    RnxSyncAtomicCas,
    RnxPtrAtomicLoadI64,
    RnxPtrAtomicStoreI64,
    RnxPtrAtomicFetchAddI64,
    RnxPtrAtomicCasI64,
    RnxPtrAtomicLoadI8,
    RnxPtrAtomicStoreI8,
    RnxPtrAtomicFetchAddI8,
    RnxPtrAtomicCasI8,
    RnxSyncChannelSend,
    RnxSyncChannelSendStr,
    RnxSyncChannelSendObj,
    RnxSyncChannelSendArray,
    RnxSyncChannelRecv,
    RnxSyncChannelTryRecv,
    RnxSyncChannelLen,
    RnxSyncChannelDrop,
    RnxMutexLock,
    RnxSyncEvict,
    RnxMutexUnlock,
    RnxMutexTryLock,
    RnxRwlockReadLock,
    RnxRwlockReadUnlock,
    RnxRwlockWriteLock,
    RnxRwlockWriteUnlock,
    RnxRwlockTryReadLock,
    RnxRwlockTryWriteLock,
    RnxCondvarWait,
    RnxCondvarWaitTimeout,
    RnxCondvarNotifyOne,
    RnxCondvarNotifyAll,
    RnxFutureStart,
    RnxFuturePoll,
    RnxFutureCancel,
    RnxSchedRegister,
    RnxSchedRegister3,
    RnxSchedSignal,
    RnxSchedSignalError,
    RnxSchedAfter,
    RnxSchedCancel,
    RnxSchedDrain,
    RnxSchedPoke,
    RnxSchedWaitActivity,
    RnxBarrierWait,
    RnxDebugLiveCount,
    RnxThreadJoinVal,
    RnxThreadJoinErr,
    RnxTaskAwaitVal,
    RnxTaskAwaitErr,
    RnxPoolNew,
    RnxMathSqrt,
    RnxMathSin,
    RnxMathCos,
    RnxMathTan,
    RnxMathAtan2,
    RnxMathPow,
    RnxMathFloor,
    RnxMathCeil,
    RnxMathRound,
    RnxMathLog,
    RnxFloatNan,
    RnxFloatToBits,
    RnxFloatFromBits,
    RnxFloat32ToBits,
    RnxFloat32FromBits,
    RnxFloat32ToStr,
    RnxFloatFma,
    RnxPrngSeed,
    RnxPrngNext,
    RnxTestEvent,
    RnxClockWallMs,
}

const BUILTIN_NAMES: &[(&str, BuiltinId)] = &[
    ("streq", BuiltinId::Streq),
    ("strcmp", BuiltinId::Strcmp),
    ("assert", BuiltinId::Assert),
    ("__testCheck", BuiltinId::TestCheck),
    ("__rnx_clock_mono", BuiltinId::RnxClockMono),
    ("__rnx_dev_tick", BuiltinId::RnxDevTick),
    ("__rnx_black_box", BuiltinId::RnxBlackBox),
    ("__rnx_any_box", BuiltinId::RnxAnyBox),
    ("__rnx_any_unbox", BuiltinId::RnxAnyUnbox),
    ("__rnx_any_unbox_heap", BuiltinId::RnxAnyUnboxHeap),
    ("__rnx_any_release_box", BuiltinId::RnxAnyReleaseBox),
    ("__rnx_any_retain", BuiltinId::RnxAnyRetain),
    ("__rnx_array_sync_from_any", BuiltinId::RnxArraySyncFromAny),
    ("__rnx_crypto_random_u64", BuiltinId::RnxCryptoRandomU64),
    ("__rnx_crypto_aes_gcm_encrypt", BuiltinId::RnxCryptoAesGcmEncrypt),
    ("__rnx_crypto_aes_gcm_decrypt", BuiltinId::RnxCryptoAesGcmDecrypt),
    ("__rnx_crypto_ed25519_generate", BuiltinId::RnxCryptoEd25519Generate),
    ("__rnx_crypto_ed25519_public", BuiltinId::RnxCryptoEd25519Public),
    ("__rnx_crypto_ed25519_sign", BuiltinId::RnxCryptoEd25519Sign),
    ("__rnx_crypto_ed25519_verify", BuiltinId::RnxCryptoEd25519Verify),
    ("__rnx_file_open", BuiltinId::RnxFileOpen),
    ("__rnx_file_close", BuiltinId::RnxFileClose),
    ("__rnx_file_flush", BuiltinId::RnxFileFlush),
    ("__rnx_file_seek", BuiltinId::RnxFileSeek),
    ("__rnx_file_tell", BuiltinId::RnxFileTell),
    ("__rnx_file_lock", BuiltinId::RnxFileLock),
    ("__rnx_file_unlock", BuiltinId::RnxFileUnlock),
    ("__rnx_file_lock_err", BuiltinId::RnxFileLockErr),
    ("__rnx_io_read_line", BuiltinId::RnxIoReadLine),
    ("__rnx_io_is_tty", BuiltinId::RnxIoIsTty),
    ("__rnx_io_warn_missing_arg", BuiltinId::RnxIoWarnMissingArg),
    ("__rnx_io_winsize", BuiltinId::RnxIoWinsize),
    ("__rnx_io_set_raw", BuiltinId::RnxIoSetRaw),
    ("__rnx_file_from_handle", BuiltinId::RnxFileFromHandle),
    ("__rnx_arena_alloc", BuiltinId::RnxArenaAlloc),
    ("__rnx_arena_destroy", BuiltinId::RnxArenaDestroy),
    ("__rnx_arena_global_reset", BuiltinId::RnxArenaGlobalReset),
    ("__rnx_arena_install_global", BuiltinId::RnxArenaInstallGlobal),
    ("__rnx_arena_new", BuiltinId::RnxArenaNew),
    ("__rnx_arena_reset", BuiltinId::RnxArenaReset),
    ("__rnx_arena_generation", BuiltinId::RnxArenaGeneration),
    ("__rnx_arena_track", BuiltinId::RnxArenaTrack),
    ("__rnx_arena_pop_tracked", BuiltinId::RnxArenaPopTracked),
    ("__rnx_bytes_alloc", BuiltinId::RnxBytesAlloc),
    ("__rnx_bytes_free", BuiltinId::RnxBytesFree),
    ("__rnx_bytes_len", BuiltinId::RnxBytesLen),
    ("__rnx_bytes_cap", BuiltinId::RnxBytesCap),
    ("__rnx_bytes_data", BuiltinId::RnxBytesData),
    ("__rnx_bytes_copy_within", BuiltinId::RnxBytesCopyWithin),
    ("__rnx_bytes_to_array", BuiltinId::RnxBytesToArray),
    ("__rnx_bytes_from_array", BuiltinId::RnxBytesFromArray),
    ("__rnx_bytes_read_u8", BuiltinId::RnxBytesReadU8),
    ("__rnx_bytes_read_i8", BuiltinId::RnxBytesReadI8),
    ("__rnx_bytes_read_u16le", BuiltinId::RnxBytesReadU16le),
    ("__rnx_bytes_read_u16be", BuiltinId::RnxBytesReadU16be),
    ("__rnx_bytes_read_i16le", BuiltinId::RnxBytesReadI16le),
    ("__rnx_bytes_read_i16be", BuiltinId::RnxBytesReadI16be),
    ("__rnx_bytes_read_u32le", BuiltinId::RnxBytesReadU32le),
    ("__rnx_bytes_read_u32be", BuiltinId::RnxBytesReadU32be),
    ("__rnx_bytes_read_i32le", BuiltinId::RnxBytesReadI32le),
    ("__rnx_bytes_read_i32be", BuiltinId::RnxBytesReadI32be),
    ("__rnx_bytes_read_i64le", BuiltinId::RnxBytesReadI64le),
    ("__rnx_bytes_read_i64be", BuiltinId::RnxBytesReadI64be),
    ("__rnx_bytes_write_u8", BuiltinId::RnxBytesWriteU8),
    ("__rnx_bytes_write_u16le", BuiltinId::RnxBytesWriteU16le),
    ("__rnx_bytes_write_u16be", BuiltinId::RnxBytesWriteU16be),
    ("__rnx_bytes_write_u32le", BuiltinId::RnxBytesWriteU32le),
    ("__rnx_bytes_write_u32be", BuiltinId::RnxBytesWriteU32be),
    ("__rnx_bytes_write_u64le", BuiltinId::RnxBytesWriteU64le),
    ("__rnx_bytes_write_u64be", BuiltinId::RnxBytesWriteU64be),
    ("__rnx_bytes_read_f32le", BuiltinId::RnxBytesReadF32le),
    ("__rnx_bytes_read_f32be", BuiltinId::RnxBytesReadF32be),
    ("__rnx_bytes_read_f64le", BuiltinId::RnxBytesReadF64le),
    ("__rnx_bytes_read_f64be", BuiltinId::RnxBytesReadF64be),
    ("__rnx_bytes_write_f32le", BuiltinId::RnxBytesWriteF32le),
    ("__rnx_bytes_write_f32be", BuiltinId::RnxBytesWriteF32be),
    ("__rnx_bytes_write_f64le", BuiltinId::RnxBytesWriteF64le),
    ("__rnx_bytes_write_f64be", BuiltinId::RnxBytesWriteF64be),
    ("__rnx_bytes_read_string", BuiltinId::RnxBytesReadString),
    ("__rnx_bytes_write_string", BuiltinId::RnxBytesWriteString),
    ("__rnx_file_read_bytes", BuiltinId::RnxFileReadBytes),
    ("__rnx_file_write_bytes", BuiltinId::RnxFileWriteBytes),
    ("__rnx_file_read_text", BuiltinId::RnxFileReadText),
    ("__rnx_file_read_text_err", BuiltinId::RnxFileReadTextErr),
    ("__rnx_file_write_text", BuiltinId::RnxFileWriteText),
    ("__rnx_path_exists", BuiltinId::RnxPathExists),
    ("__rnx_path_remove", BuiltinId::RnxPathRemove),
    ("__rnx_fs_exists", BuiltinId::RnxFsExists),
    ("__rnx_fs_is_file", BuiltinId::RnxFsIsFile),
    ("__rnx_fs_is_dir", BuiltinId::RnxFsIsDir),
    ("__rnx_fs_stat", BuiltinId::RnxFsStat),
    ("__rnx_fs_stat_err", BuiltinId::RnxFsStatErr),
    ("__rnx_fs_read_dir", BuiltinId::RnxFsReadDir),
    ("__rnx_fs_read_dir_err", BuiltinId::RnxFsReadDirErr),
    ("__rnx_fs_pool_depth", BuiltinId::RnxFsPoolDepth),
    ("__rnx_fs_glob", BuiltinId::RnxFsGlob),
    ("__rnx_fs_glob_err", BuiltinId::RnxFsGlobErr),
    ("__rnx_fs_read_link", BuiltinId::RnxFsReadLink),
    ("__rnx_fs_read_link_err", BuiltinId::RnxFsReadLinkErr),
    ("__rnx_fs_canonicalize", BuiltinId::RnxFsCanonicalize),
    ("__rnx_fs_canonicalize_err", BuiltinId::RnxFsCanonicalizeErr),
    ("__rnx_fs_remove", BuiltinId::RnxFsRemove),
    ("__rnx_fs_remove_err", BuiltinId::RnxFsRemoveErr),
    ("__rnx_fs_remove_all", BuiltinId::RnxFsRemoveAll),
    ("__rnx_fs_remove_all_err", BuiltinId::RnxFsRemoveAllErr),
    ("__rnx_fs_mkdir_err", BuiltinId::RnxFsMkdirErr),
    ("__rnx_fs_copy_err", BuiltinId::RnxFsCopyErr),
    ("__rnx_fs_move_err", BuiltinId::RnxFsMoveErr),
    ("__rnx_fs_rename_err", BuiltinId::RnxFsRenameErr),
    ("__rnx_fs_truncate_err", BuiltinId::RnxFsTruncateErr),
    ("__rnx_fs_chmod_err", BuiltinId::RnxFsChmodErr),
    ("__rnx_fs_symlink_err", BuiltinId::RnxFsSymlinkErr),
    ("__rnx_fs_fsync_err", BuiltinId::RnxFsFsyncErr),
    ("__rnx_fs_read_text", BuiltinId::RnxFsReadText),
    ("__rnx_fs_read_text_err", BuiltinId::RnxFsReadTextErr),
    ("__rnx_fs_write_text", BuiltinId::RnxFsWriteText),
    ("__rnx_fs_write_text_err", BuiltinId::RnxFsWriteTextErr),
    ("__rnx_fs_read_bytes", BuiltinId::RnxFsReadBytes),
    ("__rnx_fs_read_bytes_err", BuiltinId::RnxFsReadBytesErr),
    ("__rnx_fs_write_bytes", BuiltinId::RnxFsWriteBytes),
    ("__rnx_fs_write_bytes_err", BuiltinId::RnxFsWriteBytesErr),
    ("__rnx_fs_mmap", BuiltinId::RnxFsMmap),
    ("__rnx_fs_mmap_err", BuiltinId::RnxFsMmapErr),
    ("__rnx_fs_mmap_anon", BuiltinId::RnxFsMmapAnon),
    ("__rnx_fs_mmap_anon_err", BuiltinId::RnxFsMmapAnonErr),
    ("__rnx_fs_mmap_addr", BuiltinId::RnxFsMmapAddr),
    ("__rnx_fs_mmap_len", BuiltinId::RnxFsMmapLen),
    ("__rnx_fs_mmap_flush", BuiltinId::RnxFsMmapFlush),
    ("__rnx_fs_mmap_close", BuiltinId::RnxFsMmapClose),
    ("__rnx_env_args_count", BuiltinId::RnxEnvArgsCount),
    ("__rnx_env_args_get", BuiltinId::RnxEnvArgsGet),
    ("__rnx_env_get", BuiltinId::RnxEnvGet),
    ("__rnx_env_has", BuiltinId::RnxEnvHas),
    ("__rnx_env_set", BuiltinId::RnxEnvSet),
    ("__rnx_env_cwd", BuiltinId::RnxEnvCwd),
    ("__rnx_host_version", BuiltinId::RnxHostVersion),
    ("__rnx_env_exit", BuiltinId::RnxEnvExit),
    ("__rnx_net_connect_start", BuiltinId::RnxNetConnectStart),
    ("__rnx_net_take_error", BuiltinId::RnxNetTakeError),
    ("__rnx_net_connect_wait", BuiltinId::RnxNetConnectWait),
    ("__rnx_net_recv_or_wait", BuiltinId::RnxNetRecvOrWait),
    ("__rnx_net_send_or_wait", BuiltinId::RnxNetSendOrWait),
    ("__rnx_net_send_buf", BuiltinId::RnxNetSendBuf),
    ("__rnx_net_recv_array", BuiltinId::RnxNetRecvArray),
    ("__rnx_net_recv_get", BuiltinId::RnxNetRecvGet),
    ("__rnx_net_error_text", BuiltinId::RnxNetErrorText),
    ("__rnx_net_close", BuiltinId::RnxNetClose),
    ("__rnx_reactor_bind_connect", BuiltinId::RnxReactorBindConnect),
    ("__rnx_reactor_bind_recv", BuiltinId::RnxReactorBindRecv),
    ("__rnx_reactor_bind_recv_buf", BuiltinId::RnxReactorBindRecvBuf),
    ("__rnx_reactor_bind_send", BuiltinId::RnxReactorBindSend),
    ("__rnx_reactor_bind_send_buf", BuiltinId::RnxReactorBindSendBuf),
    ("__rnx_reactor_cancel_task", BuiltinId::RnxReactorBindCancelTask),
    ("__rnx_reactor_bind_accept", BuiltinId::RnxReactorBindAccept),
    ("__rnx_reactor_bind_dns", BuiltinId::RnxReactorBindDns),
    ("__rnx_reactor_bind_handshake", BuiltinId::RnxReactorBindHandshake),
    ("__rnx_reactor_bind_tls_recv", BuiltinId::RnxReactorBindTlsRecv),
    ("__rnx_reactor_bind_tls_send", BuiltinId::RnxReactorBindTlsSend),
    ("__rnx_dns_lookup_start", BuiltinId::RnxDnsLookupStart),
    ("__rnx_dns_lookup_wait", BuiltinId::RnxDnsLookupWait),
    ("__rnx_dns_lookup_get", BuiltinId::RnxDnsLookupGet),
    ("__rnx_dns_lookup_error", BuiltinId::RnxDnsLookupError),
    ("__rnx_net_listener_bind", BuiltinId::RnxNetListenerBind),
    ("__rnx_net_listener_bind_reuseport", BuiltinId::RnxNetListenerBindReusePort),
    ("__rnx_net_listener_port", BuiltinId::RnxNetListenerPort),
    ("__rnx_net_listener_accept_start", BuiltinId::RnxNetListenerAcceptStart),
    ("__rnx_net_listener_accept_wait", BuiltinId::RnxNetListenerAcceptWait),
    ("__rnx_net_listener_close", BuiltinId::RnxNetListenerClose),
    ("__rnx_tls_connect_start", BuiltinId::RnxTlsConnectStart),
    ("__rnx_tls_handshake_start", BuiltinId::RnxTlsHandshakeStart),
    ("__rnx_tls_handshake_wait", BuiltinId::RnxTlsHandshakeWait),
    ("__rnx_tls_recv_or_wait", BuiltinId::RnxTlsRecvOrWait),
    ("__rnx_tls_send_or_wait", BuiltinId::RnxTlsSendOrWait),
    ("__rnx_tls_recv_get", BuiltinId::RnxTlsRecvGet),
    ("__rnx_tls_error_text", BuiltinId::RnxTlsErrorText),
    ("__rnx_tls_close", BuiltinId::RnxTlsClose),
    ("__rnx_process_pid", BuiltinId::RnxProcessPid),
    ("__rnx_process_remove_env", BuiltinId::RnxProcessRemoveEnv),
    ("__rnx_process_all_env_count", BuiltinId::RnxProcessAllEnvCount),
    ("__rnx_process_all_env_get", BuiltinId::RnxProcessAllEnvGet),
    ("__rnx_process_chdir", BuiltinId::RnxProcessChdir),
    ("__rnx_process_spawn", BuiltinId::RnxProcessSpawn),
    ("__rnx_process_run", BuiltinId::RnxProcessRun),
    ("__rnx_process_pid_of", BuiltinId::RnxProcessPidOf),
    ("__rnx_process_write_stdin", BuiltinId::RnxProcessWriteStdin),
    ("__rnx_process_read_stdout", BuiltinId::RnxProcessReadStdout),
    ("__rnx_process_read_stderr", BuiltinId::RnxProcessReadStderr),
    ("__rnx_process_close_stdin", BuiltinId::RnxProcessCloseStdin),
    ("__rnx_process_wait", BuiltinId::RnxProcessWait),
    ("__rnx_process_try_wait", BuiltinId::RnxProcessTryWait),
    ("__rnx_process_kill", BuiltinId::RnxProcessKill),
    ("__rnx_process_take_stdout", BuiltinId::RnxProcessTakeStdout),
    ("__rnx_process_take_stderr", BuiltinId::RnxProcessTakeStderr),
    ("__rnx_process_exit_code", BuiltinId::RnxProcessExitCode),
    ("__rnx_process_forget", BuiltinId::RnxProcessForget),
    ("__rnx_os_platform", BuiltinId::RnxOsPlatform),
    ("__rnx_os_arch", BuiltinId::RnxOsArch),
    ("__rnx_os_hostname", BuiltinId::RnxOsHostname),
    ("__rnx_os_tmpdir", BuiltinId::RnxOsTmpdir),
    ("__rnx_os_homedir", BuiltinId::RnxOsHomedir),
    ("__rnx_os_cpu_count", BuiltinId::RnxOsCpuCount),
    ("__rnx_os_uptime", BuiltinId::RnxOsUptime),
    ("__rnx_cpu_features", BuiltinId::RnxCpuFeatures),
    ("__rnx_cpu_has", BuiltinId::RnxCpuHas),
    ("__rnx_hw_register", BuiltinId::RnxHwRegister),
    ("__rnx_hw_register_code", BuiltinId::RnxHwRegisterCode),
    ("__rnx_hw_enable", BuiltinId::RnxHwEnable),
    ("__rnx_hw_disable", BuiltinId::RnxHwDisable),
    ("__rnx_hw_enabled", BuiltinId::RnxHwEnabled),
    ("__rnx_hw_end", BuiltinId::RnxHwEnd),
    ("__rnx_port_in", BuiltinId::RnxPortIn),
    ("__rnx_port_out", BuiltinId::RnxPortOut),
    ("__rnx_asm_wait", BuiltinId::RnxAsmWait),
    ("__rnx_asm_pause", BuiltinId::RnxAsmPause),
    ("__rnx_asm_barrier", BuiltinId::RnxAsmBarrier),
    ("__rnx_sysreg_read", BuiltinId::RnxSysregRead),
    ("__rnx_sysreg_write", BuiltinId::RnxSysregWrite),
    ("__rnx_msr_read", BuiltinId::RnxMsrRead),
    ("__rnx_msr_write", BuiltinId::RnxMsrWrite),
    ("__rnx_cpuid", BuiltinId::RnxCpuid),
    ("__rnx_rdtsc", BuiltinId::RnxRdtsc),
    ("__rnx_cr3_read", BuiltinId::RnxCr3Read),
    ("__rnx_cr3_write", BuiltinId::RnxCr3Write),
    ("__rnx_invlpg", BuiltinId::RnxInvlpg),
    ("__rnx_dc_cvac", BuiltinId::RnxDcCvac),
    ("__rnx_ic_ivau", BuiltinId::RnxIcIvau),
    ("__rnx_asm_dsb", BuiltinId::RnxAsmDsb),
    ("__rnx_asm_dmb", BuiltinId::RnxAsmDmb),
    ("__rnx_asm_isb", BuiltinId::RnxAsmIsb),
    ("__rnx_string_len", BuiltinId::RnxStringLen),
    ("__rnx_string_slice", BuiltinId::RnxStringSlice),
    ("__rnx_string_index_of", BuiltinId::RnxStringIndexOf),
    ("__rnx_string_index_of_from", BuiltinId::RnxStringIndexOfFrom),
    ("__rnx_string_trim", BuiltinId::RnxStringTrim),
    ("__rnx_string_concat", BuiltinId::RnxStringConcat),
    ("__rnx_string_split", BuiltinId::RnxStringSplit),
    ("__rnx_int_to_str", BuiltinId::RnxIntToStr),
    ("__rnx_uint_to_str", BuiltinId::RnxUintToStr),
    ("__rnx_bool_to_str", BuiltinId::RnxBoolToStr),
    ("__rnx_float_to_str", BuiltinId::RnxFloatToStr),
    ("__rnx_string_char_code_at", BuiltinId::RnxStringCharCodeAt),
    ("__rnx_string_from_char_code", BuiltinId::RnxStringFromCharCode),
    ("__rnx_array_len", BuiltinId::RnxArrayLen),
    ("__rnx_array_pop", BuiltinId::RnxArrayPop),
    ("__rnx_array_slice", BuiltinId::RnxArraySlice),
    ("__rnx_any_tag", BuiltinId::RnxAnyTag),
    ("__rnx_obj_class", BuiltinId::RnxObjClass),
    ("__rnx_error_class", BuiltinId::RnxErrorClass),
    ("__rnx_error_unbox", BuiltinId::RnxErrorUnbox),
    ("__rnx_error_str", BuiltinId::RnxErrorStr),
    ("__rnx_error_record_message", BuiltinId::RnxErrorRecordMessage),
    ("__rnx_error_record_location", BuiltinId::RnxErrorRecordLocation),
    ("__rnx_error_record_backtrace", BuiltinId::RnxErrorRecordBacktrace),
    ("__rnx_error_record_kind", BuiltinId::RnxErrorRecordKind),
    ("__rnx_error_record_origin", BuiltinId::RnxErrorRecordOrigin),
    ("__rnx_error_record_frame_count", BuiltinId::RnxErrorRecordFrameCount),
    ("__rnx_error_record_release", BuiltinId::RnxErrorRecordRelease),
    ("__rnx_error_take_last", BuiltinId::RnxErrorTakeLast),
    ("__rnx_async_reject", BuiltinId::RnxAsyncReject),
    ("__rnx_note_type", BuiltinId::RnxNoteType),
    ("__rnx_io_pretty", BuiltinId::RnxIoPretty),
    ("__rnx_any_to_str", BuiltinId::RnxAnyToStr),
    ("__rnx_eq_any_str", BuiltinId::RnxEqAnyStr),
    ("__rnx_eq_any", BuiltinId::RnxEqAny),
    ("__rnx_type_name", BuiltinId::RnxTypeName),
    ("__rnx_typeof_any", BuiltinId::RnxTypeofAny),
    ("__rnx_map_new", BuiltinId::RnxMapNew),
    ("__rnx_map_set", BuiltinId::RnxMapSet),
    ("__rnx_map_get", BuiltinId::RnxMapGet),
    ("__rnx_map_has", BuiltinId::RnxMapHas),
    ("__rnx_map_delete", BuiltinId::RnxMapDelete),
    ("__rnx_map_len", BuiltinId::RnxMapLen),
    ("__rnx_map_clear", BuiltinId::RnxMapClear),
    ("__rnx_map_keys", BuiltinId::RnxMapKeys),
    ("__rnx_map_values", BuiltinId::RnxMapValues),
    ("__rnx_gmap_new", BuiltinId::RnxGmapNew),
    ("__rnx_gmap_free", BuiltinId::RnxGmapFree),
    ("__rnx_gmap_set", BuiltinId::RnxGmapSet),
    ("__rnx_gmap_get", BuiltinId::RnxGmapGet),
    ("__rnx_gmap_has", BuiltinId::RnxGmapHas),
    ("__rnx_gmap_delete", BuiltinId::RnxGmapDelete),
    ("__rnx_gmap_len", BuiltinId::RnxGmapLen),
    ("__rnx_gmap_clear", BuiltinId::RnxGmapClear),
    ("__rnx_gmap_keys", BuiltinId::RnxGmapKeys),
    ("__rnx_gmap_values", BuiltinId::RnxGmapValues),
    ("__rnx_gmap_next_key", BuiltinId::RnxGmapNextKey),
    ("__rnx_gmap_key_at", BuiltinId::RnxGmapKeyAt),
    ("__rnx_regex_compile", BuiltinId::RnxRegexCompile),
    ("__rnx_regex_error", BuiltinId::RnxRegexError),
    ("__rnx_regex_fail", BuiltinId::RnxRegexFail),
    ("__rnx_regex_free", BuiltinId::RnxRegexFree),
    ("__rnx_regex_escape", BuiltinId::RnxRegexEscape),
    ("__rnx_regex_is_match", BuiltinId::RnxRegexIsMatch),
    ("__rnx_regex_capture_count", BuiltinId::RnxRegexCaptureCount),
    ("__rnx_regex_group_names", BuiltinId::RnxRegexGroupNames),
    ("__rnx_regex_group_index", BuiltinId::RnxRegexGroupIndex),
    ("__rnx_regex_captures_spans", BuiltinId::RnxRegexCapturesSpans),
    ("__rnx_regex_capture_texts", BuiltinId::RnxRegexCaptureTexts),
    ("__rnx_regex_replace", BuiltinId::RnxRegexReplace),
    ("__rnx_regex_split", BuiltinId::RnxRegexSplit),
    ("__rnx_json_parse", BuiltinId::RnxJsonParse),
    ("__rnx_json_parse_err", BuiltinId::RnxJsonParseErr),
    ("__rnx_json_stringify", BuiltinId::RnxJsonStringify),
    ("__rnx_json_stringify_into", BuiltinId::RnxJsonStringifyInto),
    ("__rnx_json_parse_typed", BuiltinId::RnxJsonParseTyped),
    ("__rnx_json_unwrap", BuiltinId::RnxJsonUnwrap),
    ("__rnx_sync_atomic_get", BuiltinId::RnxSyncAtomicGet),
    ("__rnx_sync_atomic_set", BuiltinId::RnxSyncAtomicSet),
    ("__rnx_sync_atomic_fetch_add", BuiltinId::RnxSyncAtomicFetchAdd),
    ("__rnx_sync_atomic_cas", BuiltinId::RnxSyncAtomicCas),
    ("__rnx_ptr_atomic_load_i64", BuiltinId::RnxPtrAtomicLoadI64),
    ("__rnx_ptr_atomic_store_i64", BuiltinId::RnxPtrAtomicStoreI64),
    ("__rnx_ptr_atomic_fetch_add_i64", BuiltinId::RnxPtrAtomicFetchAddI64),
    ("__rnx_ptr_atomic_cas_i64", BuiltinId::RnxPtrAtomicCasI64),
    ("__rnx_ptr_atomic_load_i8", BuiltinId::RnxPtrAtomicLoadI8),
    ("__rnx_ptr_atomic_store_i8", BuiltinId::RnxPtrAtomicStoreI8),
    ("__rnx_ptr_atomic_fetch_add_i8", BuiltinId::RnxPtrAtomicFetchAddI8),
    ("__rnx_ptr_atomic_cas_i8", BuiltinId::RnxPtrAtomicCasI8),
    ("__rnx_sync_channel_send", BuiltinId::RnxSyncChannelSend),
    ("__rnx_sync_channel_send_str", BuiltinId::RnxSyncChannelSendStr),
    ("__rnx_sync_channel_send_obj", BuiltinId::RnxSyncChannelSendObj),
    ("__rnx_sync_channel_send_array", BuiltinId::RnxSyncChannelSendArray),
    ("__rnx_sync_channel_recv", BuiltinId::RnxSyncChannelRecv),
    ("__rnx_sync_channel_try_recv", BuiltinId::RnxSyncChannelTryRecv),
    ("__rnx_sync_channel_len", BuiltinId::RnxSyncChannelLen),
    ("__rnx_sync_channel_drop", BuiltinId::RnxSyncChannelDrop),
    ("__rnx_mutex_lock", BuiltinId::RnxMutexLock),
    ("__rnx_sync_evict", BuiltinId::RnxSyncEvict),
    ("__rnx_mutex_unlock", BuiltinId::RnxMutexUnlock),
    ("__rnx_mutex_try_lock", BuiltinId::RnxMutexTryLock),
    ("__rnx_rwlock_read_lock", BuiltinId::RnxRwlockReadLock),
    ("__rnx_rwlock_read_unlock", BuiltinId::RnxRwlockReadUnlock),
    ("__rnx_rwlock_write_lock", BuiltinId::RnxRwlockWriteLock),
    ("__rnx_rwlock_write_unlock", BuiltinId::RnxRwlockWriteUnlock),
    ("__rnx_rwlock_try_read_lock", BuiltinId::RnxRwlockTryReadLock),
    ("__rnx_rwlock_try_write_lock", BuiltinId::RnxRwlockTryWriteLock),
    ("__rnx_condvar_wait", BuiltinId::RnxCondvarWait),
    ("__rnx_condvar_wait_timeout", BuiltinId::RnxCondvarWaitTimeout),
    ("__rnx_condvar_notify_one", BuiltinId::RnxCondvarNotifyOne),
    ("__rnx_condvar_notify_all", BuiltinId::RnxCondvarNotifyAll),
    ("__rnx_future_start", BuiltinId::RnxFutureStart),
    ("__rnx_future_poll", BuiltinId::RnxFuturePoll),
    ("__rnx_future_cancel", BuiltinId::RnxFutureCancel),
    ("__rnx_sched_register", BuiltinId::RnxSchedRegister),
    ("__rnx_sched_register3", BuiltinId::RnxSchedRegister3),
    ("__rnx_sched_signal", BuiltinId::RnxSchedSignal),
    ("__rnx_sched_signal_error", BuiltinId::RnxSchedSignalError),
    ("__rnx_sched_after", BuiltinId::RnxSchedAfter),
    ("__rnx_sched_cancel", BuiltinId::RnxSchedCancel),
    ("__rnx_sched_drain", BuiltinId::RnxSchedDrain),
    ("__rnx_sched_poke", BuiltinId::RnxSchedPoke),
    ("__rnx_sched_wait_activity", BuiltinId::RnxSchedWaitActivity),
    ("__rnx_barrier_wait", BuiltinId::RnxBarrierWait),
    ("__rnx_debug_live_count", BuiltinId::RnxDebugLiveCount),
    ("__rnx_thread_join_val", BuiltinId::RnxThreadJoinVal),
    ("__rnx_thread_join_err", BuiltinId::RnxThreadJoinErr),
    ("__rnx_task_await_val", BuiltinId::RnxTaskAwaitVal),
    ("__rnx_task_await_err", BuiltinId::RnxTaskAwaitErr),
    ("__rnx_pool_new", BuiltinId::RnxPoolNew),
    ("__rnx_math_sqrt", BuiltinId::RnxMathSqrt),
    ("__rnx_math_sin", BuiltinId::RnxMathSin),
    ("__rnx_math_cos", BuiltinId::RnxMathCos),
    ("__rnx_math_tan", BuiltinId::RnxMathTan),
    ("__rnx_math_atan2", BuiltinId::RnxMathAtan2),
    ("__rnx_math_pow", BuiltinId::RnxMathPow),
    ("__rnx_math_floor", BuiltinId::RnxMathFloor),
    ("__rnx_math_ceil", BuiltinId::RnxMathCeil),
    ("__rnx_math_round", BuiltinId::RnxMathRound),
    ("__rnx_math_log", BuiltinId::RnxMathLog),
    ("__rnx_float_nan", BuiltinId::RnxFloatNan),
    ("__rnx_float_to_bits", BuiltinId::RnxFloatToBits),
    ("__rnx_float_from_bits", BuiltinId::RnxFloatFromBits),
    ("__rnx_float32_to_bits", BuiltinId::RnxFloat32ToBits),
    ("__rnx_float32_from_bits", BuiltinId::RnxFloat32FromBits),
    ("__rnx_float32_to_str", BuiltinId::RnxFloat32ToStr),
    ("__rnx_float_fma", BuiltinId::RnxFloatFma),
    ("__rnx_prng_seed", BuiltinId::RnxPrngSeed),
    ("__rnx_prng_next", BuiltinId::RnxPrngNext),
    ("__rnx_test_event", BuiltinId::RnxTestEvent),
    ("__rnx_clock_wall_ms", BuiltinId::RnxClockWallMs),
];

struct BuiltinTable {
    slots: [Option<(&'static str, BuiltinId)>; 1024],
}

impl BuiltinTable {
    fn get(&self, name: &str) -> Option<BuiltinId> {
        let mut i = builtin_hash(name) & 1023;
        loop {
            match self.slots[i] {
                None => return None,
                Some((known, id)) if known == name => return Some(id),
                Some(_) => i = (i + 1) & 1023,
            }
        }
    }
}

fn builtin_hash(name: &str) -> usize {
    let mut h: u64 = 0;
    for b in name.bytes() {
        h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    (h ^ (h >> 32)) as usize
}

static BUILTIN_TABLE: LazyLock<BuiltinTable> = LazyLock::new(|| {
    let mut slots = [None; 1024];
    for &(name, id) in BUILTIN_NAMES {
        let mut i = builtin_hash(name) & 1023;
        while slots[i].is_some() {
            i = (i + 1) & 1023;
        }
        slots[i] = Some((name, id));
    }
    BuiltinTable { slots }
});

fn builtin_id(name: &str) -> Option<BuiltinId> {
    BUILTIN_TABLE.get(name)
}

fn ptr_addr(v: &Value) -> Result<i64, ExecError> {
    match v {
        Value::Pointer(a) | Value::Int(a) => Ok(*a),
        Value::StackToken(_) => Err(ExecError::Fatal(
            "cannot perform atomic op through a stack-local token; use `Pointer.fromAddress` with a real address"
                .to_string(),
        )),
        o => Err(ExecError::Fatal(format!(
            "pointer atomic op of {}",
            o.display()
        ))),
    }
}

fn int_arg(v: &Value) -> Option<i64> {
    match v {
        Value::Int(i) => Some(*i),
        _ => None,
    }
}

fn math_builtin(name: &str, args: &[Value]) -> Result<Value, ExecError> {
    let mut xs = Vec::with_capacity(args.len());
    for a in args.iter() {
        match a {
            Value::Float(f, _) => xs.push(*f),
            Value::Int(i) => xs.push(*i as f64),
            _ => return Err(ExecError::Fatal(format!("{name} needs float args"))),
        }
    }
    let out = match (name, xs.as_slice()) {
        ("__rnx_math_sqrt", [x]) => x.sqrt(),
        ("__rnx_math_sin", [x]) => x.sin(),
        ("__rnx_math_cos", [x]) => x.cos(),
        ("__rnx_math_tan", [x]) => x.tan(),
        ("__rnx_math_atan2", [y, x]) => y.atan2(*x),
        ("__rnx_math_pow", [b, e]) => b.powf(*e),
        ("__rnx_math_floor", [x]) => x.floor(),
        ("__rnx_math_ceil", [x]) => x.ceil(),
        ("__rnx_math_round", [x]) => x.round(),
        ("__rnx_math_log", [x]) => x.ln(),
        _ => return Err(ExecError::Fatal(format!("unknown builtin `{name}`"))),
    };
    Ok(Value::Float(out, lir::instr::FloatKind::Strict))
}

impl<'a> Machine<'a> {
    #[allow(unreachable_patterns)]
    pub(super) fn builtin(&mut self, name: &str, args: &mut Vec<Value>, span: Span) -> Result<Value, ExecError> {
        match builtin_id(name) {
            Some(BuiltinId::Streq) => {
                let eq = match args.as_slice() {
                    [a, b] => match (a, b) {
                        (Value::Str(x), Value::Str(y)) => x == y,
                        _ => false,
                    },
                    _ => false,
                };
                Ok(Value::Bool(eq))
            }
            Some(BuiltinId::Strcmp) => {
                let ord = match args.as_slice() {
                    [a, b] => match (a, b) {
                        (Value::Str(x), Value::Str(y)) => {
                            if x == y {
                                0
                            } else if x < y {
                                -1
                            } else {
                                1
                            }
                        }
                        _ => 0,
                    },
                    _ => 0,
                };
                Ok(Value::Int(ord))
            }
            Some(BuiltinId::Assert) => match args.as_slice() {
                [c, m] => {
                    if !c.truthy() {
                        let text = m.display();
                        if crate::native::assert_strict() {
                            self.note_error(span);
                            return Err(ExecError::Fatal(format!(
                                "assertion failed: {text}"
                            )));
                        }
                        self.output.push(text);
                        crate::native::test_flag_set();
                    }
                    Ok(Value::Null)
                }
                _ => Err(ExecError::Fatal("assert(condition, message) only".to_string())),
            },
            Some(BuiltinId::TestCheck) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Bool(crate::native::test_flag_check()))
            }
            Some(BuiltinId::RnxTestEvent) => match args.as_slice() {
                [Value::Str(kind), Value::Str(file), Value::Str(name), Value::Int(ns), Value::Str(message)] => {
                    if &**kind == "coverage_hit" {
                        static SEEN: std::sync::OnceLock<
                            std::sync::Mutex<std::collections::HashSet<(String, String, i64)>>,
                        > = std::sync::OnceLock::new();
                        let seen = SEEN.get_or_init(|| std::sync::Mutex::new(Default::default()));
                        let key = (file.to_string(), name.to_string(), *ns);
                        let fresh = seen.lock().map(|mut set| set.insert(key)).unwrap_or(true);
                        if !fresh {
                            return Ok(Value::Null);
                        }
                    }
                    self.output.push(crate::native::test_event_line(kind, file, name, *ns, message));
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxClockMono) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(unsafe { crate::native::rnx_clock_monotonic_nanos() } as i64))
            }
            Some(BuiltinId::RnxClockWallMs) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(unsafe { crate::native::rnx_clock_wall_ms() }))
            }
            Some(BuiltinId::RnxDevTick) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(crate::native::rnx_dev_tick()))
            }
            Some(BuiltinId::RnxBlackBox) => match args.as_slice() {
                [v] => Ok(v.clone()),
                _ => Err(self.native_value_error(span)),
            }
            Some(BuiltinId::RnxAnyBox) => match args.as_slice() {
                [_, v] => Ok(v.clone()),
                _ => Err(self.native_value_error(span)),
            }
            Some(BuiltinId::RnxAnyUnbox) => match args.as_slice() {
                [v] => Ok(v.clone()),
                _ => Err(self.native_value_error(span)),
            }
            Some(BuiltinId::RnxAnyUnboxHeap) => match args.as_slice() {
                [v] => Ok(v.clone()),
                _ => Err(self.native_value_error(span)),
            }
            Some(BuiltinId::RnxAnyReleaseBox) => match args.as_slice() {
                [_] => Ok(Value::Null),
                _ => Err(self.native_value_error(span)),
            }
            Some(BuiltinId::RnxArraySyncFromAny) => match args.as_slice() {
                [Value::Array { id: dst }, Value::Array { id: src }, Value::Int(_), Value::Int(_)] => {
                    let dst = *dst;
                    let src = *src;
                    if dst == src {
                        return Ok(Value::Null);
                    }
                    let elems = match self.arrays.with_live(src, |live| live.elems.clone()) {
                        Some(e) => e,
                        None => {
                            return Err(ExecError::Fatal(
                                "array sync from dead array".to_string(),
                            ))
                        }
                    };
                    for (i, v) in elems.iter().enumerate() {
                        let sv = self.shared(v.clone());
                        let old = self.arrays.with_live(dst, |live| {
                            if i < live.elems.len() {
                                Some(std::mem::replace(&mut live.elems[i], sv))
                            } else {
                                live.elems.push(sv);
                                None
                            }
                        });
                        match old {
                            Some(Some(old)) => self.drop_value(old)?,
                            Some(None) => {}
                            None => {
                                return Err(ExecError::Fatal(
                                    "array sync into dead array".to_string(),
                                ))
                            }
                        }
                    }
                    let extra: Vec<Value> = match self.arrays.with_live(dst, |live| {
                        if live.elems.len() > elems.len() {
                            live.elems.drain(elems.len()..).collect()
                        } else {
                            Vec::new()
                        }
                    }) {
                        Some(e) => e,
                        None => {
                            return Err(ExecError::Fatal(
                                "array sync into dead array".to_string(),
                            ))
                        }
                    };
                    for v in extra {
                        self.drop_value(v)?;
                    }
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            }
            Some(BuiltinId::RnxAnyRetain) => match args.as_slice() {
                [_] => Ok(Value::Null),
                _ => Err(self.native_value_error(span)),
            }
            Some(BuiltinId::RnxCryptoRandomU64) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(unsafe { crate::native::rnx_crypto_random_u64() } as i64))
            }
            Some(BuiltinId::RnxCryptoAesGcmEncrypt) => match args.as_slice() {
                [
                    Value::Int(key),
                    Value::Int(nonce),
                    Value::Int(plaintext),
                    Value::Int(aad),
                    Value::Int(has_aad),
                ] => Ok(Value::Int(unsafe {
                    crate::native::rnx_crypto_aes_gcm_encrypt(
                        *key as usize as *mut u8,
                        *nonce as usize as *mut u8,
                        *plaintext as usize as *mut u8,
                        *aad as usize as *mut u8,
                        *has_aad,
                    ) as usize as i64
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxCryptoAesGcmDecrypt) => match args.as_slice() {
                [
                    Value::Int(key),
                    Value::Int(nonce),
                    Value::Int(ciphertext),
                    Value::Int(tag),
                    Value::Int(aad),
                    Value::Int(has_aad),
                ] => Ok(Value::Int(unsafe {
                    crate::native::rnx_crypto_aes_gcm_decrypt(
                        *key as usize as *mut u8,
                        *nonce as usize as *mut u8,
                        *ciphertext as usize as *mut u8,
                        *tag as usize as *mut u8,
                        *aad as usize as *mut u8,
                        *has_aad,
                    ) as usize as i64
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxCryptoEd25519Generate) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(unsafe {
                    crate::native::rnx_crypto_ed25519_generate() as usize as i64
                }))
            }
            Some(BuiltinId::RnxCryptoEd25519Public) => match args.as_slice() {
                [Value::Int(secret)] => Ok(Value::Int(unsafe {
                    crate::native::rnx_crypto_ed25519_public(*secret as usize as *mut u8)
                        as usize as i64
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxCryptoEd25519Sign) => match args.as_slice() {
                [Value::Int(secret), Value::Int(message)] => Ok(Value::Int(unsafe {
                    crate::native::rnx_crypto_ed25519_sign(
                        *secret as usize as *mut u8,
                        *message as usize as *mut u8,
                    ) as usize as i64
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxCryptoEd25519Verify) => match args.as_slice() {
                [
                    Value::Int(public),
                    Value::Int(message),
                    Value::Int(signature),
                ] => Ok(Value::Int(unsafe {
                    crate::native::rnx_crypto_ed25519_verify(
                        *public as usize as *mut u8,
                        *message as usize as *mut u8,
                        *signature as usize as *mut u8,
                    )
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFileOpen) => match args.as_slice() {
                [Value::Str(path), Value::Int(mode)] => {
                    Ok(Value::Int(crate::native::file_open_impl(path, *mode as u64) as usize as i64))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFileClose) | Some(BuiltinId::RnxFileFlush) => match args.as_slice() {
                [Value::Int(handle)] => {
                    let h = *handle as usize as *mut u8;
                    if name == "__rnx_file_close" {
                        unsafe { crate::native::rnx_file_close(h) };
                    } else {
                        unsafe { crate::native::rnx_file_flush(h) };
                    }
                    Ok(Value::Null)
                }
                _ => Err(ExecError::Fatal(format!("{name}(handle) only"))),
            },
            Some(BuiltinId::RnxFileSeek) => match args.as_slice() {
                [Value::Int(handle), Value::Int(pos)] => {
                    Ok(Value::Int(crate::native::file_seek_impl(*handle as usize as *mut u8, *pos)))
                }
                _ => Err(ExecError::Fatal("__rnx_file_seek(handle, pos) only".to_string())),
            },
            Some(BuiltinId::RnxFileTell) => match args.as_slice() {
                [Value::Int(handle)] => {
                    Ok(Value::Int(crate::native::file_tell_impl(*handle as usize as *mut u8)))
                }
                _ => Err(ExecError::Fatal("__rnx_file_tell(handle) only".to_string())),
            },
            Some(BuiltinId::RnxFileLock) => match args.as_slice() {
                [Value::Int(handle), Value::Int(blocking)] => Ok(Value::Int(crate::native::file_lock_impl(
                    *handle as usize as *mut u8,
                    *blocking != 0,
                ))),
                _ => Err(ExecError::Fatal("__rnx_file_lock(handle, blocking) only".to_string())),
            },
            Some(BuiltinId::RnxFileUnlock) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::file_unlock_impl(
                    *handle as usize as *mut u8,
                ))),
                _ => Err(ExecError::Fatal("__rnx_file_unlock(handle) only".to_string())),
            },
            Some(BuiltinId::RnxFileLockErr) => match args.as_slice() {
                [Value::Int(_handle)] => Ok(Value::Str(std::sync::Arc::from(
                    crate::native::file_lock_err_impl(),
                ))),
                _ => Err(ExecError::Fatal("__rnx_file_lock_err(handle) only".to_string())),
            },
            Some(BuiltinId::RnxIoReadLine) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Str(std::sync::Arc::from(crate::native::read_line_impl())))
            }
            Some(BuiltinId::RnxIoIsTty) => match args.as_slice() {
                [Value::Int(fd)] => Ok(Value::Bool(crate::native::io_is_tty_impl(*fd))),
                _ => Err(ExecError::Fatal("__rnx_io_is_tty(fd) only".to_string())),
            },
            Some(BuiltinId::RnxIoWarnMissingArg) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                crate::native::rnx_io_warn_missing_arg();
                Ok(Value::Null)
            }
            Some(BuiltinId::RnxIoWinsize) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                let (cols, rows) = crate::native::io_winsize_impl();
                let id = self.arrays.alloc_with(vec![Value::Int(cols), Value::Int(rows)]);
                Ok(Value::Array { id })
            }
            Some(BuiltinId::RnxIoSetRaw) => match args.as_slice() {
                [Value::Int(fd), Value::Int(enabled)] => {
                    match crate::native::io_set_raw_impl(*fd, *enabled != 0) {
                        Ok(()) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                        Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                    }
                }
                _ => Err(ExecError::Fatal("__rnx_io_set_raw(fd, enabled) only".to_string())),
            },
            Some(BuiltinId::RnxFileFromHandle) => match args.as_slice() {
                [Value::Int(fd), Value::Int(readable), Value::Int(writable)] => {
                    Ok(Value::Int(crate::native::file_from_handle_impl(*fd, *readable != 0, *writable != 0) as usize as i64))
                }
                _ => Err(ExecError::Fatal("__rnx_file_from_handle(fd, readable, writable) only".to_string())),
            },
            Some(BuiltinId::RnxArenaNew) => match args.as_slice() {
                [Value::Int(chunk)] => {
                    Ok(Value::Int(crate::native::rnx_arena_new(*chunk as usize) as usize as i64))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxArenaAlloc) => match args.as_slice() {
                [Value::Int(handle), Value::Int(size), Value::Int(align)] => Ok(Value::Int(
                    unsafe {
                        crate::native::rnx_arena_alloc(
                            *handle as usize as *mut crate::native::RnxArena,
                            *size as usize,
                            *align as usize,
                        ) as usize as i64
                    },
                )),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxArenaReset) => match args.as_slice() {
                [Value::Int(handle)] => {
                    if let Some(tracked) = self.arena_tracked.remove(handle) {
                        for v in tracked {
                            if let Value::Obj { slot, .. } = v {
                                self.arena.release(slot);
                            }
                        }
                    }
                    unsafe {
                        crate::native::rnx_arena_reset(*handle as usize as *mut crate::native::RnxArena)
                    };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxArenaGeneration) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(
                    unsafe {
                        crate::native::rnx_arena_generation(
                            *handle as usize as *mut crate::native::RnxArena,
                        )
                    } as i64,
                )),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxArenaTrack) => match args.as_slice() {
                [Value::Int(handle), v] => {
                    let raw = match v {
                        Value::Int(p) | Value::Pointer(p) => *p as usize as *mut u8,
                        _ => core::ptr::null_mut(),
                    };
                    if !raw.is_null() {
                        unsafe {
                            crate::native::rnx_arena_track(
                                *handle as usize as *mut crate::native::RnxArena,
                                raw,
                            )
                        };
                    }
                    self.arena_tracked.entry(*handle).or_default().push(v.clone());
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxArenaPopTracked) => match args.as_slice() {
                [Value::Int(handle)] => {
                    unsafe {
                        let _ = crate::native::rnx_arena_pop_tracked(
                            *handle as usize as *mut crate::native::RnxArena,
                        );
                    }
                    let popped = self
                        .arena_tracked
                        .get_mut(handle)
                        .and_then(|list| list.pop());
                    Ok(popped.unwrap_or(Value::Int(0)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxArenaDestroy) => match args.as_slice() {
                [Value::Int(handle)] => {
                    unsafe {
                        crate::native::rnx_arena_destroy(*handle as usize as *mut crate::native::RnxArena)
                    };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxArenaGlobalReset) => match args.as_slice() {
                [] => {
                    crate::native::rnx_arena_global_reset();
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxArenaInstallGlobal) => match args.as_slice() {
                [] => match crate::native::install_allocator_global(
                    Some(crate::native::rnx_arena_alloc_fn),
                    Some(crate::native::rnx_arena_free_fn),
                ) {
                    Ok(()) => Ok(Value::Null),
                    Err(err) => Err(ExecError::Fatal(
                        match err {
                            crate::native::AllocatorInstallError::AlreadyInstalled => {
                                "rnx_set_allocator: allocator already installed".to_string()
                            }
                            crate::native::AllocatorInstallError::TooLateAfterFirstAlloc => {
                                "rnx_set_allocator: too late, an allocation already dispatched"
                                    .to_string()
                            }
                            crate::native::AllocatorInstallError::IncompletePair => {
                                "rnx_set_allocator: alloc and free must be installed together"
                                    .to_string()
                            }
                        },
                    )),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxBytesAlloc) => match args.as_slice() {
                [Value::Int(cap)] => {
                    Ok(Value::Int(crate::native::bytes_alloc_impl(*cap) as usize as i64))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxBytesFree) => match args.as_slice() {
                [Value::Int(handle)] => {
                    crate::native::bytes_free_impl(*handle as usize as *mut u8);
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxBytesLen) | Some(BuiltinId::RnxBytesCap) => match args.as_slice() {
                [Value::Int(handle)] => {
                    Ok(Value::Int(crate::native::bytes_len_impl(*handle as usize as *mut u8)))
                }
                _ => Err(ExecError::Fatal(format!("{name}(handle) only"))),
            },
            Some(BuiltinId::RnxBytesData) => match args.as_slice() {
                [Value::Int(handle)] => {
                    Ok(Value::Int(unsafe {
                        crate::native::rnx_bytes_data(*handle as usize as *mut u8) as usize as i64
                    }))
                }
                _ => Err(ExecError::Fatal(format!("{name}(handle) only"))),
            },
            Some(BuiltinId::RnxBytesCopyWithin) => match args.as_slice() {
                [Value::Int(handle), Value::Int(target), Value::Int(start), Value::Int(end)] => {
                    crate::native::bytes_copy_within_impl(
                        *handle as usize as *mut u8,
                        *target,
                        *start,
                        *end,
                    );
                    Ok(Value::Null)
                }
                _ => Err(ExecError::Fatal(
                    "__rnx_bytes_copy_within(handle, target, start, end) only".to_string(),
                )),
            },
            Some(BuiltinId::RnxBytesToArray) => match args.as_slice() {
                [Value::Int(handle)] => {
                    let bytes = &crate::native::bytes_state(*handle as usize as *mut u8).data;
                    let elems: Vec<Value> = bytes.iter().map(|b| self.shared(Value::Int(*b as i64))).collect();
                    let out = self.arrays.alloc_with(elems);
                    Ok(Value::Array { id: out })
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxBytesFromArray) => match args.as_slice() {
                [Value::Array { id }] => {
                    let elems: Vec<u8> = self
                        .arrays
                        .with_live(*id, |live| {
                            live.elems
                                .iter()
                                .map(|v| match v {
                                    Value::Int(n) => *n as u8,
                                    _ => 0,
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let buf = crate::native::bytes_alloc_impl(elems.len() as i64);
                    crate::native::bytes_state(buf).data.copy_from_slice(&elems);
                    Ok(Value::Int(buf as usize as i64))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxBytesReadU8) | Some(BuiltinId::RnxBytesReadI8) | Some(BuiltinId::RnxBytesReadU16le)
            | Some(BuiltinId::RnxBytesReadU16be) | Some(BuiltinId::RnxBytesReadI16le) | Some(BuiltinId::RnxBytesReadI16be)
            | Some(BuiltinId::RnxBytesReadU32le) | Some(BuiltinId::RnxBytesReadU32be) | Some(BuiltinId::RnxBytesReadI32le)
            | Some(BuiltinId::RnxBytesReadI32be) | Some(BuiltinId::RnxBytesReadI64le) | Some(BuiltinId::RnxBytesReadI64be) => {
                match args.as_slice() {
                    [Value::Int(handle), Value::Int(off)] => {
                        let h = *handle as usize as *mut u8;
                        let v = match name {
                            "__rnx_bytes_read_u8" => crate::native::bytes_read_impl(h, *off, 1) as i64,
                            "__rnx_bytes_read_i8" => {
                                let b = crate::native::bytes_read_impl(h, *off, 1);
                                ((b << 56) as i64) >> 56
                            }
                            "__rnx_bytes_read_u16le" => crate::native::bytes_read_impl(h, *off, 2) as i64,
                            "__rnx_bytes_read_u16be" => crate::native::bytes_read_be_impl(h, *off, 2) as i64,
                            "__rnx_bytes_read_i16le" => {
                                ((crate::native::bytes_read_impl(h, *off, 2) << 48) as i64) >> 48
                            }
                            "__rnx_bytes_read_i16be" => {
                                ((crate::native::bytes_read_be_impl(h, *off, 2) << 48) as i64) >> 48
                            }
                            "__rnx_bytes_read_u32le" => crate::native::bytes_read_impl(h, *off, 4) as i64,
                            "__rnx_bytes_read_u32be" => crate::native::bytes_read_be_impl(h, *off, 4) as i64,
                            "__rnx_bytes_read_i32le" => {
                                ((crate::native::bytes_read_impl(h, *off, 4) << 32) as i64) >> 32
                            }
                            "__rnx_bytes_read_i32be" => {
                                ((crate::native::bytes_read_be_impl(h, *off, 4) << 32) as i64) >> 32
                            }
                            "__rnx_bytes_read_i64le" => {
                                crate::native::bytes_read_impl(h, *off, 8) as i64
                            }
                            _ => crate::native::bytes_read_be_impl(h, *off, 8) as i64,
                        };
                        Ok(Value::Int(v))
                    }
                    _ => Err(ExecError::Fatal(format!("{name}(handle, offset) only"))),
                }
            }
            Some(BuiltinId::RnxBytesWriteU8) | Some(BuiltinId::RnxBytesWriteU16le) | Some(BuiltinId::RnxBytesWriteU16be)
            | Some(BuiltinId::RnxBytesWriteU32le) | Some(BuiltinId::RnxBytesWriteU32be) | Some(BuiltinId::RnxBytesWriteU64le)
            | Some(BuiltinId::RnxBytesWriteU64be) => match args.as_slice() {
                [Value::Int(handle), Value::Int(off), Value::Int(val)] => {
                    let h = *handle as usize as *mut u8;
                    match name {
                        "__rnx_bytes_write_u8" => crate::native::bytes_write_impl(h, *off, 1, *val as u64),
                        "__rnx_bytes_write_u16le" => crate::native::bytes_write_impl(h, *off, 2, *val as u64),
                        "__rnx_bytes_write_u16be" => crate::native::bytes_write_be_impl(h, *off, 2, *val as u64),
                        "__rnx_bytes_write_u32le" => crate::native::bytes_write_impl(h, *off, 4, *val as u64),
                        "__rnx_bytes_write_u32be" => crate::native::bytes_write_be_impl(h, *off, 4, *val as u64),
                        "__rnx_bytes_write_u64le" => crate::native::bytes_write_impl(h, *off, 8, *val as u64),
                        _ => crate::native::bytes_write_be_impl(h, *off, 8, *val as u64),
                    }
                    Ok(Value::Null)
                }
                _ => Err(ExecError::Fatal(format!("{name}(handle, offset, value) only"))),
            },
            Some(BuiltinId::RnxBytesReadF32le) | Some(BuiltinId::RnxBytesReadF32be) | Some(BuiltinId::RnxBytesReadF64le)
            | Some(BuiltinId::RnxBytesReadF64be) => match args.as_slice() {
                [Value::Int(handle), Value::Int(off)] => {
                    let h = *handle as usize as *mut u8;
                    let bits = match name {
                        "__rnx_bytes_read_f32le" => {
                            let b = crate::native::bytes_read_impl(h, *off, 4) as u32;
                            (f32::from_bits(b) as f64).to_bits()
                        }
                        "__rnx_bytes_read_f32be" => {
                            let b = crate::native::bytes_read_be_impl(h, *off, 4) as u32;
                            (f32::from_bits(b) as f64).to_bits()
                        }
                        "__rnx_bytes_read_f64le" => crate::native::bytes_read_impl(h, *off, 8),
                        _ => crate::native::bytes_read_be_impl(h, *off, 8),
                    };
                    Ok(Value::Float(f64::from_bits(bits), lir::instr::FloatKind::Strict))
                }
                _ => Err(ExecError::Fatal(format!("{name}(handle, offset) only"))),
            },
            Some(BuiltinId::RnxBytesWriteF32le) | Some(BuiltinId::RnxBytesWriteF32be) | Some(BuiltinId::RnxBytesWriteF64le)
            | Some(BuiltinId::RnxBytesWriteF64be) => match args.as_slice() {
                [Value::Int(handle), Value::Int(off), Value::Float(val, _)] => {
                    let h = *handle as usize as *mut u8;
                    match name {
                        "__rnx_bytes_write_f32le" => {
                            let v = *val as f32;
                            crate::native::bytes_write_impl(h, *off, 4, v.to_bits() as u64)
                        }
                        "__rnx_bytes_write_f32be" => {
                            let v = *val as f32;
                            crate::native::bytes_write_be_impl(h, *off, 4, v.to_bits() as u64)
                        }
                        "__rnx_bytes_write_f64le" => {
                            crate::native::bytes_write_impl(h, *off, 8, val.to_bits())
                        }
                        _ => crate::native::bytes_write_be_impl(h, *off, 8, val.to_bits()),
                    }
                    Ok(Value::Null)
                }
                _ => Err(ExecError::Fatal(format!("{name}(handle, offset, value) only"))),
            },
            Some(BuiltinId::RnxBytesReadString) => match args.as_slice() {
                [Value::Int(handle), Value::Int(off), Value::Int(len)] => {
                    Ok(Value::Str(std::sync::Arc::from(crate::native::bytes_read_string_impl(
                        *handle as usize as *mut u8,
                        *off,
                        *len,
                    ))))
                }
                _ => Err(ExecError::Fatal(
                    "__rnx_bytes_read_string(handle, offset, length) only".to_string(),
                )),
            },
            Some(BuiltinId::RnxBytesWriteString) => match args.as_slice() {
                [Value::Int(handle), Value::Int(off), Value::Str(text)] => {
                    Ok(Value::Int(crate::native::bytes_write_string_impl(
                        *handle as usize as *mut u8,
                        *off,
                        text.as_bytes(),
                    )))
                }
                _ => Err(ExecError::Fatal(
                    "__rnx_bytes_write_string(handle, offset, text) only".to_string(),
                )),
            },
                        Some(BuiltinId::RnxFileReadBytes) => match args.as_slice() {
                [Value::Int(fh), Value::Int(bh), Value::Int(off), Value::Int(len)] => {
                    Ok(Value::Int(crate::native::file_read_bytes_impl(
                        *fh as usize as *mut u8,
                        *bh as usize as *mut u8,
                        *off,
                        *len,
                    )))
                }
                _ => Err(ExecError::Fatal(
                    "__rnx_file_read_bytes(handle, buf, offset, len) only".to_string(),
                )),
            },
            Some(BuiltinId::RnxFileWriteBytes) => match args.as_slice() {
                [Value::Int(fh), Value::Int(bh), Value::Int(off), Value::Int(len)] => {
                    let fhandle = *fh as usize as *mut u8;
                    let bhandle = *bh as usize as *mut u8;
                    let mut captured: Option<i64> = None;
                    if !bhandle.is_null()
                        && let Some(fd) = crate::native::stdio_fd_of(fhandle)
                        && (fd == 1 || fd == 2)
                    {
                        let cap = crate::native::bytes_len_impl(bhandle);
                        let want = if *len == -1 { cap - *off } else { *len };
                        if *off >= 0 && want >= 0 && *off + want <= cap {
                            let chunk = &crate::native::bytes_state(bhandle).data
                                [*off as usize..(*off + want) as usize];
                            let text = String::from_utf8_lossy(chunk).into_owned();
                            if fd == 1 {
                                self.output.push(text);
                            } else {
                                use std::io::Write as _;
                                let _ = write!(std::io::stderr(), "{text}");
                                let _ = std::io::stderr().flush();
                            }
                            captured = Some(want);
                        }
                    }
                    match captured {
                        Some(n) => Ok(Value::Int(n)),
                        None => Ok(Value::Int(crate::native::file_write_bytes_impl(
                            fhandle, bhandle, *off, *len,
                        ))),
                    }
                }
                _ => Err(ExecError::Fatal(
                    "__rnx_file_write_bytes(handle, buf, offset, len) only".to_string(),
                )),
            },
            Some(BuiltinId::RnxFileReadText) => match args.as_slice() {                [Value::Int(handle)] => {
                    let h = *handle as usize as *mut u8;
                    if h.is_null() {
                        return Ok(Value::Str(std::sync::Arc::from(String::new())));
                    }
                    Ok(Value::Str(std::sync::Arc::from(crate::native::file_read_impl(h).unwrap_or_default())))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFileReadTextErr) => match args.as_slice() {
                [Value::Int(handle)] => {
                    let h = *handle as usize as *mut u8;
                    Ok(Value::Str(std::sync::Arc::from(crate::native::file_read_text_err_impl(h))))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFileWriteText) => match args.as_slice() {
                [Value::Int(handle), Value::Str(text)] => {
                    let h = *handle as usize as *mut u8;
                    match crate::native::stdio_fd_of(h) {
                        Some(1) => {
                            self.output.push(text.to_string());
                            Ok(Value::Int(text.len() as i64))
                        }
                        Some(2) => {
                            use std::io::Write as _;
                            let _ = write!(std::io::stderr(), "{text}");
                            let _ = std::io::stderr().flush();
                            Ok(Value::Int(text.len() as i64))
                        }
                        _ => Ok(Value::Int(crate::native::file_write_impl(h, text.as_bytes()))),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPathExists) => match args.as_slice() {
                [Value::Str(path)] => Ok(Value::Bool(std::path::Path::new(&**path).exists())),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPathRemove) => match args.as_slice() {
                [Value::Str(path)] => Ok(Value::Bool(crate::native::path_remove_impl(path))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsExists) => match args.as_slice() {
                [Value::Str(path)] => Ok(Value::Bool(crate::native::fs_exists_impl(path))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsIsFile) => match args.as_slice() {
                [Value::Str(path)] => Ok(Value::Bool(crate::native::fs_is_file_impl(path))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsIsDir) => match args.as_slice() {
                [Value::Str(path)] => Ok(Value::Bool(crate::native::fs_is_dir_impl(path))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsStat) => match args.as_slice() {
                [Value::Str(path)] => {
                    let fields = crate::native::fs_stat_fields_impl(path);
                    let elems: Vec<Value> = fields.into_iter().map(Value::Int).collect();
                    let id = self.arrays.alloc_with(elems);
                    Ok(Value::Array { id })
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsStatErr) => match args.as_slice() {
                [Value::Str(path)] => Ok(Value::Str(std::sync::Arc::from(crate::native::fs_stat_err_impl(path)))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsReadDir) => match args.as_slice() {
                [Value::Str(path)] => {
                    let items = crate::native::fs_read_dir_impl(path).unwrap_or_default();
                    let elems: Vec<Value> = items.into_iter().map(|s| Value::Str(std::sync::Arc::from(s))).collect();
                    let id = self.arrays.alloc_with(elems);
                    Ok(Value::Array { id })
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsReadDirErr) => match args.as_slice() {
                [Value::Str(path)] => match crate::native::fs_read_dir_impl(path) {
                    Ok(_) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                    Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsPoolDepth) => match args.as_slice() {
                [Value::Int(d)] => Ok(Value::Int(crate::native::fs_pool_depth_impl(*d))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsGlob) => match args.as_slice() {
                [Value::Str(pattern)] => {
                    let items = crate::native::fs_glob_impl(pattern).unwrap_or_default();
                    let elems: Vec<Value> = items.into_iter().map(|s| Value::Str(std::sync::Arc::from(s))).collect();
                    let id = self.arrays.alloc_with(elems);
                    Ok(Value::Array { id })
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsGlobErr) => match args.as_slice() {
                [Value::Str(pattern)] => match crate::native::fs_glob_impl(pattern) {
                    Ok(_) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                    Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsReadLink) => match args.as_slice() {
                [Value::Str(path)] => Ok(Value::Str(std::sync::Arc::from(
                    crate::native::fs_read_link_impl(path).unwrap_or_default(),
                ))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsReadLinkErr) => match args.as_slice() {
                [Value::Str(path)] => match crate::native::fs_read_link_impl(path) {
                    Ok(_) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                    Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsCanonicalize) => match args.as_slice() {
                [Value::Str(path)] => Ok(Value::Str(std::sync::Arc::from(
                    crate::native::fs_canonicalize_impl(path).unwrap_or_default(),
                ))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsCanonicalizeErr) => match args.as_slice() {
                [Value::Str(path)] => match crate::native::fs_canonicalize_impl(path) {
                    Ok(_) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                    Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsRemove) => match args.as_slice() {
                [Value::Str(path)] => Ok(Value::Bool(
                    crate::native::fs_remove_impl(path).unwrap_or(false),
                )),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsRemoveErr) => match args.as_slice() {
                [Value::Str(path)] => match crate::native::fs_remove_impl(path) {
                    Ok(_) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                    Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsRemoveAll) => match args.as_slice() {
                [Value::Str(path)] => Ok(Value::Bool(
                    crate::native::fs_remove_all_impl(path).unwrap_or(false),
                )),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsRemoveAllErr) => match args.as_slice() {
                [Value::Str(path)] => match crate::native::fs_remove_all_impl(path) {
                    Ok(_) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                    Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsMkdirErr) => match args.as_slice() {
                [Value::Str(path), Value::Int(recursive)] => {
                    match crate::native::fs_mkdir_impl(path, *recursive != 0) {
                        Ok(()) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                        Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsCopyErr) => match args.as_slice() {
                [Value::Str(from), Value::Str(to), Value::Int(mode)] => {
                    match crate::native::fs_copy_impl(from, to, *mode) {
                        Ok(()) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                        Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsMoveErr) => match args.as_slice() {
                [Value::Str(from), Value::Str(to)] => {
                    match crate::native::fs_move_impl(from, to) {
                        Ok(()) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                        Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsRenameErr) => match args.as_slice() {
                [Value::Str(from), Value::Str(to)] => {
                    match crate::native::fs_rename_impl(from, to) {
                        Ok(()) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                        Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsTruncateErr) => match args.as_slice() {
                [Value::Str(path), Value::Int(len)] => {
                    match crate::native::fs_truncate_impl(path, *len) {
                        Ok(()) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                        Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsChmodErr) => match args.as_slice() {
                [Value::Str(path), Value::Int(mode)] => {
                    match crate::native::fs_chmod_impl(path, *mode) {
                        Ok(()) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                        Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsSymlinkErr) => match args.as_slice() {
                [Value::Str(target), Value::Str(link)] => {
                    match crate::native::fs_symlink_impl(target, link) {
                        Ok(()) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                        Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsFsyncErr) => match args.as_slice() {
                [Value::Str(path)] => match crate::native::fs_fsync_impl(path) {
                    Ok(()) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                    Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsReadText) => match args.as_slice() {
                [Value::Str(path)] => Ok(Value::Str(std::sync::Arc::from(
                    crate::native::fs_read_text_impl(path).unwrap_or_default(),
                ))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsReadTextErr) => match args.as_slice() {
                [Value::Str(path)] => match crate::native::fs_read_text_impl(path) {
                    Ok(_) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                    Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsWriteText) => match args.as_slice() {
                [Value::Str(path), Value::Str(text), Value::Int(mode)] => Ok(Value::Int(
                    crate::native::fs_write_text_impl(path, text, *mode).unwrap_or(-1),
                )),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsWriteTextErr) => match args.as_slice() {
                [Value::Str(path), Value::Str(text), Value::Int(mode)] => {
                    match crate::native::fs_write_text_impl(path, text, *mode) {
                        Ok(_) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                        Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsReadBytes) => match args.as_slice() {
                [Value::Str(path)] => match crate::native::fs_read_bytes_impl(path) {
                    Ok(data) => Ok(Value::Int(
                        Box::into_raw(Box::new(crate::native::ByteBufferState::from_owned_vec(data)))
                            as usize as i64,
                    )),
                    Err(_) => Ok(Value::Int(0)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsReadBytesErr) => match args.as_slice() {
                [Value::Str(path)] => match crate::native::fs_read_bytes_impl(path) {
                    Ok(_) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                    Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsWriteBytes) => match args.as_slice() {
                [Value::Str(path), Value::Int(handle), Value::Int(mode)] => {
                    let data = &crate::native::bytes_state(*handle as usize as *mut u8).data;
                    Ok(Value::Int(
                        crate::native::fs_write_bytes_impl(path, data, *mode).unwrap_or(-1),
                    ))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsWriteBytesErr) => match args.as_slice() {
                [Value::Str(path), Value::Int(handle), Value::Int(mode)] => {
                    let data = &crate::native::bytes_state(*handle as usize as *mut u8).data;
                    match crate::native::fs_write_bytes_impl(path, data, *mode) {
                        Ok(_) => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                        Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsMmap) => match args.as_slice() {
                [Value::Str(path), Value::Int(mode)] => Ok(Value::Int(
                    crate::native::fs_mmap_impl(path, *mode)
                        .unwrap_or(std::ptr::null_mut()) as usize as i64,
                )),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsMmapErr) => match args.as_slice() {
                [Value::Str(path), Value::Int(mode)] => {
                    match crate::native::fs_mmap_impl(path, *mode) {
                        Ok(handle) => {
                            crate::native::fs_mmap_close_impl(handle);
                            Ok(Value::Str(std::sync::Arc::from(String::new())))
                        }
                        Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsMmapAnon) => match args.as_slice() {
                [Value::Int(len)] => Ok(Value::Int(
                    crate::native::fs_mmap_anon_impl(*len).unwrap_or(std::ptr::null_mut())
                        as usize as i64,
                )),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsMmapAnonErr) => match args.as_slice() {
                [Value::Int(len)] => match crate::native::fs_mmap_anon_impl(*len) {
                    Ok(handle) => {
                        crate::native::fs_mmap_close_impl(handle);
                        Ok(Value::Str(std::sync::Arc::from(String::new())))
                    }
                    Err(e) => Ok(Value::Str(std::sync::Arc::from(e))),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsMmapAddr) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::fs_mmap_addr_impl(
                    *handle as usize as *mut u8,
                ))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsMmapLen) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::fs_mmap_len_impl(
                    *handle as usize as *mut u8,
                ))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsMmapFlush) => match args.as_slice() {
                [Value::Int(handle)] => {
                    let _ = crate::native::fs_mmap_flush_impl(*handle as usize as *mut u8);
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFsMmapClose) => match args.as_slice() {
                [Value::Int(handle)] => {
                    crate::native::fs_mmap_close_impl(*handle as usize as *mut u8);
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxEnvArgsCount) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(unsafe { crate::native::rnx_env_args_count() }))
            }
            Some(BuiltinId::RnxEnvArgsGet) => match args.as_slice() {
                [Value::Int(i)] => {
                    let p = unsafe { crate::native::rnx_env_args_get(*i) };
                    if p.is_null() {
                        return Err(ExecError::Fatal("arg index out of bounds".to_string()));
                    }
                    Ok(Value::Str(std::sync::Arc::from(crate::native::native_str(p))))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxEnvGet) => match args.as_slice() {
                [Value::Str(key)] => Ok(Value::Str(std::sync::Arc::from(crate::native::env_get_impl(key)))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxEnvHas) => match args.as_slice() {
                [Value::Str(key)] => Ok(Value::Bool(crate::native::env_has_impl(key))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxEnvSet) => match args.as_slice() {
                [Value::Str(key), Value::Str(val)] => {
                    crate::native::env_set_impl(key, val);
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxEnvCwd) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                let p = unsafe { crate::native::rnx_env_cwd() };
                Ok(Value::Str(std::sync::Arc::from(crate::native::native_str(p))))
            }
            Some(BuiltinId::RnxHostVersion) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                let p = unsafe { crate::native::rnx_host_version() };
                Ok(Value::Str(std::sync::Arc::from(crate::native::native_str(p))))
            }
            Some(BuiltinId::RnxEnvExit) => match args.as_slice() {
                [Value::Int(code)] => {
                    use std::io::Write as _;
                    for line in self.output.drain(..) {
                        if line.ends_with('\n') {
                            let _ = write!(std::io::stdout(), "{line}");
                        } else {
                            println!("{line}");
                        }
                    }
                    let _ = std::io::stdout().flush();
                    unsafe { crate::native::rnx_env_exit(*code) };
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetConnectStart) => match args.as_slice() {
                [Value::Str(host), Value::Int(port)] => {
                    Ok(Value::Int(crate::native::reactor::net_connect_start(host, *port)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetTakeError) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::reactor::net_take_error(*handle))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetConnectWait) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::reactor::net_connect_wait(*handle))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetRecvOrWait) => match args.as_slice() {
                [Value::Int(handle), Value::Int(max)] => {
                    Ok(Value::Int(crate::native::reactor::net_recv_or_wait(*handle, *max)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetSendOrWait) => match args.as_slice() {
                [Value::Int(handle), Value::Int(byte)] => {
                    Ok(Value::Int(crate::native::reactor::net_send_or_wait(*handle, *byte)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetSendBuf) => match args.as_slice() {
                [Value::Int(handle), Value::Array { id }] => {
                    let bytes: Vec<u8> = self
                        .arrays
                        .with_live(*id, |live| {
                            live.elems
                                .iter()
                                .map(|v| match v {
                                    Value::Int(n) => *n as u8,
                                    _ => 0,
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Ok(Value::Int(crate::native::reactor::net_send_buf(*handle, bytes)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetRecvArray) => match args.as_slice() {
                [Value::Int(handle), Value::Int(n)] => {
                    let bytes = crate::native::reactor::net_recv_take(*handle, *n);
                    let elems: Vec<Value> = bytes.into_iter().map(|b| self.shared(Value::Int(b as i64))).collect();
                    let out = self.arrays.alloc_with(elems);
                    Ok(Value::Array { id: out })
                }
                _ => Err(self.native_value_error(span)),
            },
                                                            Some(BuiltinId::RnxNetRecvGet) => match args.as_slice() {
                [Value::Int(handle), Value::Int(idx)] => {
                    Ok(Value::Int(crate::native::reactor::net_recv_get(*handle, *idx)))
                }
                _ => Err(self.native_value_error(span)),
            },
                        Some(BuiltinId::RnxNetErrorText) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Str(std::sync::Arc::from(crate::native::reactor::net_error_text(*handle)))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetClose) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::reactor::net_close(*handle))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxReactorBindConnect) => match args.as_slice() {
                [Value::Int(handle), Value::Int(task)] => Ok(Value::Int(unsafe {
                    crate::native::reactor::__rnx_reactor_bind_connect(*handle, *task)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxReactorBindRecv) => match args.as_slice() {
                [Value::Int(handle), Value::Int(max), Value::Int(task)] => Ok(Value::Int(unsafe {
                    crate::native::reactor::__rnx_reactor_bind_recv(*handle, *max, *task)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxReactorBindSend) => match args.as_slice() {
                [Value::Int(handle), Value::Int(byte), Value::Int(task)] => Ok(Value::Int(unsafe {
                    crate::native::reactor::__rnx_reactor_bind_send(*handle, *byte, *task)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxReactorBindRecvBuf) => match args.as_slice() {
                [
                    Value::Int(handle),
                    Value::Int(buf),
                    Value::Int(off),
                    Value::Int(len),
                    Value::Int(task),
                    Value::Int(timeout_ms),
                ] => Ok(Value::Int(unsafe {
                    crate::native::reactor::__rnx_reactor_bind_recv_buf(*handle, *buf, *off, *len, *task, *timeout_ms)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxReactorBindSendBuf) => match args.as_slice() {
                [
                    Value::Int(handle),
                    Value::Int(buf),
                    Value::Int(off),
                    Value::Int(len),
                    Value::Int(task),
                    Value::Int(timeout_ms),
                ] => Ok(Value::Int(unsafe {
                    crate::native::reactor::__rnx_reactor_bind_send_buf(*handle, *buf, *off, *len, *task, *timeout_ms)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxReactorBindCancelTask) => match args.as_slice() {
                [Value::Int(task)] => Ok(Value::Int(unsafe {
                    crate::native::reactor::__rnx_reactor_cancel_task(*task)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxReactorBindAccept) => match args.as_slice() {
                [Value::Int(handle), Value::Int(task)] => Ok(Value::Int(unsafe {
                    crate::native::reactor::__rnx_reactor_bind_accept(*handle, *task)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxReactorBindDns) => match args.as_slice() {
                [Value::Int(slot), Value::Int(task)] => Ok(Value::Int(unsafe {
                    crate::native::reactor::__rnx_reactor_bind_dns(*slot, *task)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxReactorBindHandshake) => match args.as_slice() {
                [Value::Int(handle), Value::Int(task)] => Ok(Value::Int(unsafe {
                    crate::native::reactor::tls::__rnx_reactor_bind_handshake(*handle, *task)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxReactorBindTlsRecv) => match args.as_slice() {
                [Value::Int(handle), Value::Int(max), Value::Int(task)] => Ok(Value::Int(unsafe {
                    crate::native::reactor::tls::__rnx_reactor_bind_tls_recv(*handle, *max, *task)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxReactorBindTlsSend) => match args.as_slice() {
                [Value::Int(handle), Value::Int(byte), Value::Int(task)] => Ok(Value::Int(unsafe {
                    crate::native::reactor::tls::__rnx_reactor_bind_tls_send(*handle, *byte, *task)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxDnsLookupStart) => match args.as_slice() {
                [Value::Str(host)] => {
                    Ok(Value::Int(crate::native::reactor::dns_lookup_start(host)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxDnsLookupWait) => match args.as_slice() {
                [Value::Int(slot)] => Ok(Value::Int(crate::native::reactor::dns_lookup_wait(*slot))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxDnsLookupGet) => match args.as_slice() {
                [Value::Int(slot)] => Ok(Value::Str(std::sync::Arc::from(crate::native::reactor::dns_lookup_get(*slot)))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxDnsLookupError) => match args.as_slice() {
                [Value::Int(slot)] => {
                    Ok(Value::Str(std::sync::Arc::from(crate::native::reactor::dns_lookup_error(*slot))))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetListenerBind) => match args.as_slice() {
                [Value::Str(host), Value::Int(port)] => {
                    Ok(Value::Int(crate::native::reactor::net_listener_bind(host, *port)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetListenerBindReusePort) => match args.as_slice() {
                [Value::Str(host), Value::Int(port)] => {
                    Ok(Value::Int(crate::native::reactor::net_listener_bind_reuseport(host, *port)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetListenerPort) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::reactor::net_listener_port(*handle))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetListenerAcceptStart) => match args.as_slice() {
                [Value::Int(handle)] => {
                    Ok(Value::Int(crate::native::reactor::net_listener_accept_start(*handle)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetListenerAcceptWait) => match args.as_slice() {
                [Value::Int(slot)] => Ok(Value::Int(crate::native::reactor::net_listener_accept_wait(*slot))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxNetListenerClose) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::reactor::net_listener_close(*handle))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxTlsConnectStart) => match args.as_slice() {
                [Value::Int(tcp), Value::Str(domain)] => {
                    Ok(Value::Int(crate::native::reactor::tls::tls_connect_start(*tcp, domain)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxTlsHandshakeStart) => match args.as_slice() {
                [Value::Int(handle)] => {
                    Ok(Value::Int(crate::native::reactor::tls::tls_handshake_start(*handle)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxTlsHandshakeWait) => match args.as_slice() {
                [Value::Int(slot)] => {
                    Ok(Value::Int(crate::native::reactor::tls::tls_handshake_wait(*slot)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxTlsRecvOrWait) => match args.as_slice() {
                [Value::Int(handle), Value::Int(max)] => {
                    Ok(Value::Int(crate::native::reactor::tls::tls_recv_or_wait(*handle, *max)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxTlsSendOrWait) => match args.as_slice() {
                [Value::Int(handle), Value::Int(byte)] => {
                    Ok(Value::Int(crate::native::reactor::tls::tls_send_or_wait(*handle, *byte)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxTlsRecvGet) => match args.as_slice() {
                [Value::Int(handle), Value::Int(idx)] => {
                    Ok(Value::Int(crate::native::reactor::tls::tls_recv_get(*handle, *idx)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxTlsErrorText) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Str(std::sync::Arc::from(crate::native::reactor::tls::tls_error_text(*handle)))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxTlsClose) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::reactor::tls::tls_close(*handle))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessPid) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(std::process::id() as i64))
            }
            Some(BuiltinId::RnxProcessRemoveEnv) => match args.as_slice() {
                [Value::Str(key)] => {
                    unsafe { std::env::remove_var(&**key) };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessAllEnvCount) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(std::env::vars().count() as i64))
            }
            Some(BuiltinId::RnxProcessAllEnvGet) => match args.as_slice() {
                [Value::Int(index)] => match std::env::vars().nth(*index as usize) {
                    Some((k, v)) => Ok(Value::Str(std::sync::Arc::from(format!("{k}={v}")))),
                    None => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessChdir) => match args.as_slice() {
                [Value::Str(path)] => {
                    Ok(Value::Int(crate::native::process_chdir_impl(path)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessSpawn) => match args.as_slice() {
                [Value::Str(cmd), Value::Array { id: a }, Value::Str(cwd), Value::Array { id: e }, Value::Int(si), Value::Int(so), Value::Int(se)] => {
                    let arg_list = self.strings_of(*a)?;
                    let env_list = self.strings_of(*e)?;
                    Ok(Value::Int(crate::native::process_spawn_impl(cmd, &arg_list, cwd, &env_list, *si, *so, *se)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessRun) => match args.as_slice() {
                [Value::Str(cmd), Value::Array { id: a }, Value::Str(cwd), Value::Array { id: e }, Value::Int(si), Value::Int(so), Value::Int(se)] => {
                    let arg_list = self.strings_of(*a)?;
                    let env_list = self.strings_of(*e)?;
                    Ok(Value::Int(crate::native::process_run_impl(cmd, &arg_list, cwd, &env_list, *si, *so, *se)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessPidOf) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::process_pid_of_impl(*handle))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessWriteStdin) => match args.as_slice() {
                [Value::Int(handle), Value::Int(buf), Value::Int(off), Value::Int(len)] => {
                    Ok(Value::Int(crate::native::process_write_stdin_impl(*handle, *buf as usize as *mut u8, *off, *len)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessReadStdout) => match args.as_slice() {
                [Value::Int(handle), Value::Int(buf), Value::Int(off), Value::Int(len)] => {
                    Ok(Value::Int(crate::native::process_read_pipe_impl(*handle, 1, *buf as usize as *mut u8, *off, *len)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessReadStderr) => match args.as_slice() {
                [Value::Int(handle), Value::Int(buf), Value::Int(off), Value::Int(len)] => {
                    Ok(Value::Int(crate::native::process_read_pipe_impl(*handle, 2, *buf as usize as *mut u8, *off, *len)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessCloseStdin) => match args.as_slice() {
                [Value::Int(handle)] => {
                    crate::native::process_close_stdin_impl(*handle);
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessWait) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::process_wait_impl(*handle))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessTryWait) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::process_try_wait_impl(*handle))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessKill) => match args.as_slice() {
                [Value::Int(handle), Value::Int(sig)] => Ok(Value::Int(crate::native::process_kill_impl(*handle, *sig))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessTakeStdout) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::process_take_pipe_impl(*handle, 1))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessTakeStderr) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::process_take_pipe_impl(*handle, 2))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessExitCode) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::process_exit_code_impl(*handle))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxProcessForget) => match args.as_slice() {
                [Value::Int(handle)] => {
                    crate::native::process_forget_impl(*handle);
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxOsPlatform) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Str(std::sync::Arc::from(std::env::consts::OS.to_string())))
            }
            Some(BuiltinId::RnxOsArch) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Str(std::sync::Arc::from(std::env::consts::ARCH.to_string())))
            }
            Some(BuiltinId::RnxOsHostname) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                let p = unsafe { crate::native::rnx_os_hostname() };
                let s = crate::native::native_str(p);
                unsafe { crate::native::rnx_release_str(p) };
                Ok(Value::Str(std::sync::Arc::from(s)))
            }
            Some(BuiltinId::RnxOsTmpdir) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                let p = unsafe { crate::native::rnx_os_tmpdir() };
                let s = crate::native::native_str(p);
                unsafe { crate::native::rnx_release_str(p) };
                Ok(Value::Str(std::sync::Arc::from(s)))
            }
            Some(BuiltinId::RnxOsHomedir) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                let p = unsafe { crate::native::rnx_os_homedir() };
                let s = crate::native::native_str(p);
                unsafe { crate::native::rnx_release_str(p) };
                Ok(Value::Str(std::sync::Arc::from(s)))
            }
            Some(BuiltinId::RnxOsCpuCount) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(unsafe { crate::native::rnx_os_cpu_count() }))
            }
            Some(BuiltinId::RnxOsUptime) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Float(f64::from_bits(unsafe { crate::native::rnx_os_uptime() }), lir::instr::FloatKind::Strict))
            }
            Some(BuiltinId::RnxCpuFeatures) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(unsafe { crate::native::rnx_cpu_features() as i64 }))
            }
            Some(BuiltinId::RnxCpuHas) => match args.as_slice() {
                [v] => match int_arg(v) {
                    Some(f) => Ok(Value::Bool(unsafe { crate::native::rnx_cpu_has(f) != 0 })),
                    _ => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxHwRegister) => match args.as_slice() {
                [v, f] => match (int_arg(v), int_arg(f)) {
                    (Some(v), Some(f)) => Ok(Value::Bool(unsafe {
                        crate::native::__rnx_hw_register(v, f) != 0
                    })),
                    _ => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxHwRegisterCode) => match args.as_slice() {
                [f, a] => {
                    let addr = match a {
                        Value::Closure(c) => Some(c.func as i64),
                        _ => int_arg(a),
                    };
                    match (int_arg(f), addr) {
                        (Some(f), Some(addr)) => {
                            unsafe { crate::native::__rnx_hw_register_code(f, addr) };
                            Ok(Value::Null)
                        }
                        _ => Err(self.native_value_error(span)),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxHwEnable) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                unsafe { crate::native::__rnx_hw_enable() };
                Ok(Value::Null)
            }
            Some(BuiltinId::RnxHwDisable) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                unsafe { crate::native::__rnx_hw_disable() };
                Ok(Value::Null)
            }
            Some(BuiltinId::RnxHwEnabled) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Bool(unsafe { crate::native::__rnx_hw_enabled() != 0 }))
            }
            Some(BuiltinId::RnxHwEnd) => match args.as_slice() {
                [v] => match int_arg(v) {
                    Some(v) => {
                        unsafe { crate::native::__rnx_hw_end(v) };
                        Ok(Value::Null)
                    }
                    None => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPortIn) => match args.as_slice() {
                [p] => match int_arg(p) {
                    Some(p) => Ok(Value::Int(unsafe { crate::native::__rnx_port_in(p) })),
                    None => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPortOut) => match args.as_slice() {
                [p, v] => match (int_arg(p), int_arg(v)) {
                    (Some(p), Some(v)) => {
                        unsafe { crate::native::__rnx_port_out(p, v) };
                        Ok(Value::Null)
                    }
                    _ => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxAsmWait) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                unsafe { crate::native::__rnx_asm_wait() };
                Ok(Value::Null)
            }
            Some(BuiltinId::RnxAsmPause) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                unsafe { crate::native::__rnx_asm_pause() };
                Ok(Value::Null)
            }
            Some(BuiltinId::RnxAsmBarrier) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                unsafe { crate::native::__rnx_asm_barrier() };
                Ok(Value::Null)
            }
            Some(BuiltinId::RnxSysregRead) => match args.as_slice() {
                [r] => match int_arg(r) {
                    Some(r) => Ok(Value::Int(unsafe { crate::native::__rnx_sysreg_read(r) })),
                    None => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxSysregWrite) => match args.as_slice() {
                [r, v] => match (int_arg(r), int_arg(v)) {
                    (Some(r), Some(v)) => {
                        unsafe { crate::native::__rnx_sysreg_write(r, v) };
                        Ok(Value::Null)
                    }
                    _ => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMsrRead) => match args.as_slice() {
                [i] => match int_arg(i) {
                    Some(i) => Ok(Value::Int(unsafe { crate::native::__rnx_msr_read(i) })),
                    None => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMsrWrite) => match args.as_slice() {
                [i, v] => match (int_arg(i), int_arg(v)) {
                    (Some(i), Some(v)) => {
                        unsafe { crate::native::__rnx_msr_write(i, v) };
                        Ok(Value::Null)
                    }
                    _ => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxCpuid) => match args.as_slice() {
                [leaf, sub, which] => match (int_arg(leaf), int_arg(sub), int_arg(which)) {
                    (Some(leaf), Some(sub), Some(which)) => {
                        Ok(Value::Int(unsafe { crate::native::__rnx_cpuid(leaf, sub, which) }))
                    }
                    _ => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRdtsc) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(unsafe { crate::native::__rnx_rdtsc() }))
            }
            Some(BuiltinId::RnxCr3Read) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(unsafe { crate::native::__rnx_cr3_read() }))
            }
            Some(BuiltinId::RnxCr3Write) => match args.as_slice() {
                [v] => match int_arg(v) {
                    Some(v) => {
                        unsafe { crate::native::__rnx_cr3_write(v) };
                        Ok(Value::Null)
                    }
                    None => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxInvlpg) => match args.as_slice() {
                [a] => match int_arg(a) {
                    Some(a) => {
                        unsafe { crate::native::__rnx_invlpg(a) };
                        Ok(Value::Null)
                    }
                    None => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxDcCvac) => match args.as_slice() {
                [a] => match int_arg(a) {
                    Some(a) => {
                        unsafe { crate::native::__rnx_dc_cvac(a) };
                        Ok(Value::Null)
                    }
                    None => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxIcIvau) => match args.as_slice() {
                [a] => match int_arg(a) {
                    Some(a) => {
                        unsafe { crate::native::__rnx_ic_ivau(a) };
                        Ok(Value::Null)
                    }
                    None => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxAsmDsb) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                unsafe { crate::native::__rnx_asm_dsb() };
                Ok(Value::Null)
            }
            Some(BuiltinId::RnxAsmDmb) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                unsafe { crate::native::__rnx_asm_dmb() };
                Ok(Value::Null)
            }
            Some(BuiltinId::RnxAsmIsb) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                unsafe { crate::native::__rnx_asm_isb() };
                Ok(Value::Null)
            }
            Some(BuiltinId::RnxStringLen) => match args.as_slice() {
                [Value::Str(s)] => Ok(Value::Int(s.chars().count() as i64)),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxStringSlice) => match args.as_slice() {
                [Value::Str(s), Value::Int(start), Value::Int(end)] => {
                    let ascii = s.is_ascii();
                    let total = if ascii { s.len() as i64 } else { s.chars().count() as i64 };
                    let lo = (*start).clamp(0, total) as usize;
                    let hi = (*end).clamp(0, total) as usize;
                    if lo >= hi {
                        return Ok(Value::Str(std::sync::Arc::from(String::new())));
                    }
                    if ascii {
                        return Ok(Value::Str(std::sync::Arc::from(s[lo..hi].to_string())));
                    }
                    let mut start_b = s.len();
                    let mut end_b = s.len();
                    let mut ci = 0usize;
                    for (b, _) in s.char_indices() {
                        if ci == lo {
                            start_b = b;
                        }
                        if ci == hi {
                            end_b = b;
                            break;
                        }
                        ci += 1;
                    }
                    if ci < hi {
                        end_b = s.len();
                    }
                    Ok(Value::Str(std::sync::Arc::from(s[start_b.min(end_b)..end_b].to_string())))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxStringIndexOf) => match args.as_slice() {
                [Value::Str(s), Value::Str(nd)] => {
                    if nd.is_empty() {
                        return Ok(Value::Int(0));
                    }
                    match s.find(&**nd) {
                        Some(byte) => {
                            if s.is_ascii() {
                                Ok(Value::Int(byte as i64))
                            } else {
                                Ok(Value::Int(s[..byte].chars().count() as i64))
                            }
                        }
                        None => Ok(Value::Int(-1)),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxStringIndexOfFrom) => match args.as_slice() {
                [Value::Str(s), Value::Str(nd), Value::Int(from)] => {
                    let ascii = s.is_ascii();
                    let total = if ascii { s.len() as i64 } else { s.chars().count() as i64 };
                    let start = (*from).clamp(0, total);
                    if nd.is_empty() {
                        return Ok(Value::Int(start));
                    }
                    if ascii {
                        let su = start as usize;
                        match s[su..].find(&**nd) {
                            Some(rel) => Ok(Value::Int(start + rel as i64)),
                            None => Ok(Value::Int(-1)),
                        }
                    } else {
                        let su = start as usize;
                        let mut byte_off = s.len();
                        let mut ci = 0usize;
                        for (b, _) in s.char_indices() {
                            if ci == su {
                                byte_off = b;
                                break;
                            }
                            ci += 1;
                        }
                        match s[byte_off..].find(&**nd) {
                            Some(rel) => {
                                Ok(Value::Int(start + s[byte_off..byte_off + rel].chars().count() as i64))
                            }
                            None => Ok(Value::Int(-1)),
                        }
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxStringTrim) => match args.as_slice() {
                [Value::Str(s)] => Ok(Value::Str(std::sync::Arc::from(s.trim().to_string()))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxStringConcat) => match args.as_slice() {
                [Value::Str(a), Value::Str(b)] => {
                    let mut out = String::with_capacity(a.len() + b.len());
                    out.push_str(a);
                    out.push_str(b);
                    Ok(Value::Str(std::sync::Arc::from(out)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxStringSplit) => match args.as_slice() {
                [Value::Str(s), Value::Str(nd)] => {
                    let parts: Vec<Value> = if nd.is_empty() {
                        s.chars().map(|c| Value::Str(std::sync::Arc::from(c.to_string()))).collect()
                    } else {
                        let mut out = Vec::new();
                        let mut start = 0usize;
                        for (i, _) in s.match_indices(&**nd) {
                            out.push(Value::Str(std::sync::Arc::from(s[start..i].to_string())));
                            start = i + nd.len();
                        }
                        out.push(Value::Str(std::sync::Arc::from(s[start..].to_string())));
                        out
                    };
                    let id = self.arrays.alloc_with(parts);
                    Ok(Value::Array { id })
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxIntToStr) => match args.as_slice() {
                [Value::Int(v)] => Ok(Value::Str(std::sync::Arc::from(v.to_string()))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxUintToStr) => match args.as_slice() {
                [Value::UInt(v)] => Ok(Value::Str(std::sync::Arc::from(v.to_string()))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxBoolToStr) => match args.as_slice() {
                [Value::Bool(b)] => Ok(Value::Str(std::sync::Arc::from(b.to_string()))),
                [Value::Int(v)] => Ok(Value::Str(std::sync::Arc::from((*v != 0).to_string()))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFloatToStr) => match args.as_slice() {
                [Value::Float(f, _)] => {
                    let p = unsafe { crate::native::rnx_float_to_str(f.to_bits()) };
                    let s = crate::native::native_str(p);
                    unsafe { crate::native::rnx_release_str(p) };
                    Ok(Value::Str(std::sync::Arc::from(s)))
                }
                [Value::Int(v)] => {
                    let p = unsafe { crate::native::rnx_float_to_str(*v as u64) };
                    let s = crate::native::native_str(p);
                    unsafe { crate::native::rnx_release_str(p) };
                    Ok(Value::Str(std::sync::Arc::from(s)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxStringCharCodeAt) => match args.as_slice() {                [Value::Str(s), Value::Int(i)] => {
                    if *i < 0 {
                        return Ok(Value::Int(-1));
                    }
                    Ok(Value::Int(s.chars().nth(*i as usize).map(|c| c as i64).unwrap_or(-1)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxStringFromCharCode) => match args.as_slice() {
                [Value::Int(c)] => {
                    if *c < 0 {
                        return Ok(Value::Str(std::sync::Arc::from(String::new())));
                    }
                    match char::from_u32(*c as u32) {
                        Some(ch) => Ok(Value::Str(std::sync::Arc::from(ch.to_string()))),
                        None => Ok(Value::Str(std::sync::Arc::from(String::new()))),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxArrayLen) => match args.as_slice() {
                [Value::Array { id }] => match self.arrays.len(*id) {
                    Some(n) => Ok(Value::Int(n as i64)),
                    None => Err(ExecError::Fatal("len on dead array".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxArrayPop) => match args.as_slice() {
                [Value::Array { id }, _] => match self.arrays.with_live(*id, |live| {
                    live.elems.pop().unwrap_or(Value::Null)
                }) {
                    Some(v) => Ok(v),
                    None => Err(ExecError::Fatal("pop on dead array".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxArraySlice) => match args.as_slice() {
                [Value::Array { id }, Value::Int(start), Value::Int(end), Value::Int(incl), ..] => {
                    let id = *id;
                    let n = self.arrays.len(id).unwrap_or(0) as i64;
                    let mut lo = (*start).clamp(0, n);
                    let mut hi = if *incl != 0 { end.saturating_add(1) } else { *end }.clamp(0, n);
                    if lo >= hi {
                        lo = 0;
                        hi = 0;
                    }
                    let elems: Vec<Value> = self
                        .arrays
                        .with_live(id, |live| {
                            live.elems[(lo as usize)..(hi as usize)].to_vec()
                        })
                        .unwrap_or_default();
                    let elems: Vec<Value> = elems.into_iter().map(|e| self.shared(e)).collect();
                    let out = self.arrays.alloc_with(elems);
                    Ok(Value::Array { id: out })
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxAnyTag) => match args.as_slice() {
                [v] => Ok(Value::Int(match v {
                    Value::Int(_) => 0,
                    Value::Bool(_) => 1,
                    Value::Float(_, _) => 2,
                    Value::Str(_) => 3,
                    _ => 4,
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxObjClass) => match args.as_slice() {
                [Value::Obj { slot, epoch }] => {
                    let ci = self.arena.get(*slot, *epoch).unwrap_or(usize::MAX);
                    Ok(Value::Int(if ci == usize::MAX { 0 } else { ci as i64 + 1 }))
                }
                [Value::Struct { class, .. }] => Ok(Value::Int(*class as i64 + 1)),
                [_] => Ok(Value::Int(0)),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxErrorClass) => match args.as_slice() {
                [Value::Obj { slot, epoch }] => {
                    let ci = self.arena.get(*slot, *epoch).unwrap_or(usize::MAX);
                    Ok(Value::Int(if ci == usize::MAX { 0 } else { ci as i64 + 1 }))
                }
                [Value::Struct { class, .. }] => Ok(Value::Int(*class as i64 + 1)),
                [_] => Ok(Value::Int(0)),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxErrorUnbox) => match args.as_slice() {
                [v @ Value::Obj { .. }] | [v @ Value::Struct { .. }] => Ok(v.clone()),
                [_] => Ok(Value::Null),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxErrorStr) => match args.as_slice() {
                [v] => Ok(Value::Str(std::sync::Arc::from(v.display()))),
                _ => Err(self.native_value_error(span)),
            },
            #[cfg(all(not(target_arch = "wasm32"), not(reactor_stub)))]
            Some(BuiltinId::RnxErrorRecordMessage) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Str(std::sync::Arc::from(crate::native::error_message_text(*handle)))),
                _ => Ok(Value::Str(std::sync::Arc::from(String::new()))),
            },
            #[cfg(all(not(target_arch = "wasm32"), not(reactor_stub)))]
            Some(BuiltinId::RnxErrorRecordLocation) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Str(std::sync::Arc::from(crate::native::error_location_text(*handle)))),
                _ => Ok(Value::Str(std::sync::Arc::from(String::new()))),
            },
            #[cfg(all(not(target_arch = "wasm32"), not(reactor_stub)))]
            Some(BuiltinId::RnxErrorRecordBacktrace) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Str(std::sync::Arc::from(crate::native::error_backtrace_text(*handle)))),
                _ => Ok(Value::Str(std::sync::Arc::from(String::new()))),
            },
            #[cfg(all(not(target_arch = "wasm32"), not(reactor_stub)))]
            Some(BuiltinId::RnxErrorRecordKind) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::rnx_error_kind(*handle))),
                _ => Ok(Value::Int(0)),
            },
            #[cfg(all(not(target_arch = "wasm32"), not(reactor_stub)))]
            Some(BuiltinId::RnxErrorRecordOrigin) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::rnx_error_origin(*handle))),
                _ => Ok(Value::Int(0)),
            },
            #[cfg(all(not(target_arch = "wasm32"), not(reactor_stub)))]
            Some(BuiltinId::RnxErrorRecordFrameCount) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::rnx_error_frame_count(*handle))),
                _ => Ok(Value::Int(0)),
            },
            #[cfg(all(not(target_arch = "wasm32"), not(reactor_stub)))]
            Some(BuiltinId::RnxErrorRecordRelease) => match args.as_slice() {
                [Value::Int(handle)] => Ok(Value::Int(crate::native::rnx_error_record_release(*handle))),
                _ => Ok(Value::Int(0)),
            },
            #[cfg(all(not(target_arch = "wasm32"), not(reactor_stub)))]
            Some(BuiltinId::RnxErrorTakeLast) => Ok(Value::Int(crate::native::rnx_error_take_last())),
            Some(BuiltinId::RnxAsyncReject) => match args.as_slice() {
                [Value::Str(reason), Value::Int(error)] => {
                    let handle = crate::native::resolve_error_handle(*error);
                    crate::native::set_pending_error(reason, handle);
                    Ok(Value::Int(1))
                }
                _ => Ok(Value::Int(1)),
            },
            Some(BuiltinId::RnxNoteType) => Ok(Value::Null),
            Some(BuiltinId::RnxIoPretty) => match args.as_slice() {
                [v, Value::Int(fd)] => Ok(Value::Str(std::sync::Arc::from(self.to_pretty_colored(v, *fd)))),
                _ => Err(ExecError::Fatal("__rnx_io_pretty(value, fd) only".to_string())),
            },
            Some(BuiltinId::RnxAnyToStr) => match args.as_slice() {
                [v] => Ok(Value::Str(std::sync::Arc::from(self.to_pretty(v)))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxEqAnyStr) => match args.as_slice() {
                [v, Value::Str(s)] => Ok(Value::Bool(matches!(v, Value::Str(t) if t == s))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxEqAny) => match args.as_slice() {
                [a, b] => Ok(Value::Bool(eq(a, b))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxTypeName) => match args.as_slice() {
                [Value::Int(idx)] => {
                    let name = self
                        .module
                        .classes
                        .get(*idx as usize)
                        .map(|c| c.name.rsplit('.').next().unwrap_or(&c.name).to_string())
                        .unwrap_or_else(|| "Unknown".to_string());
                    Ok(Value::Str(std::sync::Arc::from(name)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxTypeofAny) => match args.as_slice() {
                [v] => {
                    let name = match v {
                        Value::Int(_) => "Int".to_string(),
                        Value::Bool(_) => "Bool".to_string(),
                        Value::Float(_, _) => "Float".to_string(),
                        Value::Str(_) => "String".to_string(),
                        Value::Null => "Null".to_string(),
                        Value::Array { .. } => "Array".to_string(),
                        Value::Range { .. } => "Range".to_string(),
                        Value::Enum(ev) => self
                            .module
                            .enums
                            .get(ev.enu)
                            .map(|e| e.name.rsplit('.').next().unwrap_or(&e.name).to_string())
                            .unwrap_or_else(|| "Unknown".to_string()),
                        Value::Obj { slot, epoch } => self
                            .arena
                            .get(*slot, *epoch)
                            .and_then(|c| self.module.classes.get(c))
                            .map(|c| c.name.rsplit('.').next().unwrap_or(&c.name).to_string())
                            .unwrap_or_else(|| "Unknown".to_string()),
                        Value::Struct { class, .. } => self
                            .module
                            .classes
                            .get(*class)
                            .map(|c| c.name.rsplit('.').next().unwrap_or(&c.name).to_string())
                            .unwrap_or_else(|| "Unknown".to_string()),
                        _ => "Unknown".to_string(),
                    };
                    Ok(Value::Str(std::sync::Arc::from(name)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMapNew) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(self.maps.alloc()))
            }
            Some(BuiltinId::RnxMapSet) => match args.as_slice() {
                [Value::Int(h), Value::Str(k), Value::Int(v)] => {
                    match self.maps.with_mut(*h, |m| m.set(k, *v as u64)) {
                        Some(_) => {}
                        None => return Err(ExecError::Fatal("set on dead map".to_string())),
                    }
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMapGet) => match args.as_slice() {
                [Value::Int(h), Value::Str(k)] => match self.maps.with(*h, |m| m.get(k)) {
                    Some(v) => Ok(Value::Int(v as i64)),
                    None => Err(ExecError::Fatal("get on dead map".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMapHas) => match args.as_slice() {
                [Value::Int(h), Value::Str(k)] => match self.maps.with(*h, |m| m.has(k)) {
                    Some(v) => Ok(Value::Bool(v)),
                    None => Err(ExecError::Fatal("has on dead map".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMapDelete) => match args.as_slice() {
                [Value::Int(h), Value::Str(k)] => match self.maps.with_mut(*h, |m| m.delete(k)) {
                    Some(v) => Ok(Value::Bool(v)),
                    None => Err(ExecError::Fatal("delete on dead map".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMapLen) => match args.as_slice() {
                [Value::Int(h)] => match self.maps.with(*h, |m| m.len()) {
                    Some(v) => Ok(Value::Int(v as i64)),
                    None => Err(ExecError::Fatal("len on dead map".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMapClear) => match args.as_slice() {
                [Value::Int(h)] => match self.maps.with_mut(*h, |m| {
                    m.clear();
                }) {
                    Some(_) => Ok(Value::Null),
                    None => Err(ExecError::Fatal("clear on dead map".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMapKeys) => match args.as_slice() {
                [Value::Int(h)] => match self.maps.with(*h, |m| {
                    m.keys().into_iter().map(|s| Value::Str(std::sync::Arc::from(s))).collect::<Vec<_>>()
                }) {
                    Some(v) => Ok(self.new_array(v)),
                    None => Err(ExecError::Fatal("keys on dead map".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMapValues) => match args.as_slice() {
                [Value::Int(h)] => match self.maps.with(*h, |m| {
                    m.values().into_iter().map(|v| Value::Int(v as i64)).collect::<Vec<_>>()
                }) {
                    Some(v) => Ok(self.new_array(v)),
                    None => Err(ExecError::Fatal("values on dead map".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxGmapNew) => {
                if !args.is_empty() {
                    return Err(self.native_arity_error(span));
                }
                Ok(Value::Int(self.gmaps.alloc()))
            }
            Some(BuiltinId::RnxGmapFree) => match args.as_slice() {
                [Value::Int(h)] if self.json_maps.contains(h) => {
                    self.json_release_ref(*h)?;
                    Ok(Value::Null)
                }
                [Value::Int(h)] => match self.gmaps.remove(*h) {
                    Some(mut st) => {
                        for v in st.drain() {
                            self.drop_value(v)?;
                        }
                        Ok(Value::Null)
                    }
                    None => Err(ExecError::Fatal("free on dead map".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxGmapSet) => match args.as_slice() {
                [Value::Int(h), k, v] => {
                    let key = Self::gmap_key(k)?;
                    let val = self.shared(v.clone());
                    let old = match self.gmaps.with_mut(*h, |m| m.set(key, val)) {
                        Some(v) => v,
                        None => return Err(ExecError::Fatal("set on dead map".to_string())),
                    };
                    if let Some(o) = old {
                        self.drop_value(o)?;
                    }
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxGmapGet) => match args.as_slice() {
                [Value::Int(h), k] => {
                    let key = Self::gmap_key(k)?;
                    match self.gmaps.with(*h, |m| m.get(&key)) {
                        Some(Some(v)) => {
                            if let Value::Pointer(ph) = &v {
                                if self.json_maps.contains(ph) {
                                    self.json_retain_ref(*ph);
                                }
                            }
                            Ok(self.shared(v))
                        }
                        Some(None) => Ok(Value::Null),
                        None => Err(ExecError::Fatal("get on dead map".to_string())),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxGmapHas) => match args.as_slice() {
                [Value::Int(h), k] => {
                    let key = Self::gmap_key(k)?;
                    match self.gmaps.with(*h, |m| m.has(&key)) {
                        Some(v) => Ok(Value::Bool(v)),
                        None => Err(ExecError::Fatal("has on dead map".to_string())),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxGmapDelete) => match args.as_slice() {
                [Value::Int(h), k] => {
                    let key = Self::gmap_key(k)?;
                    let old = match self.gmaps.with_mut(*h, |m| m.delete(&key)) {
                        Some(v) => v,
                        None => return Err(ExecError::Fatal("delete on dead map".to_string())),
                    };
                    let found = old.is_some();
                    if let Some(o) = old {
                        self.drop_value(o)?;
                    }
                    Ok(Value::Bool(found))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxGmapLen) => match args.as_slice() {
                [Value::Int(h)] => match self.gmaps.with(*h, |m| m.len()) {
                    Some(v) => Ok(Value::Int(v as i64)),
                    None => Err(ExecError::Fatal("len on dead map".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxGmapClear) => match args.as_slice() {
                [Value::Int(h)] => {
                    let old = match self.gmaps.with_mut(*h, |m| m.clear()) {
                        Some(v) => v,
                        None => return Err(ExecError::Fatal("clear on dead map".to_string())),
                    };
                    for v in old {
                        self.drop_value(v)?;
                    }
                    Ok(Value::Null)
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxGmapKeys) => match args.as_slice() {
                [Value::Int(h)] => match self.gmaps.with(*h, |m| m.live_keys()) {
                    Some(v) => Ok(self.new_array(v)),
                    None => Err(ExecError::Fatal("keys on dead map".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxGmapValues) => match args.as_slice() {
                [Value::Int(h)] => match self.gmaps.with(*h, |m| m.live_vals()) {
                    Some(v) => {
                        for x in &v {
                            if let Value::Pointer(ph) = x {
                                if self.json_maps.contains(ph) {
                                    self.json_retain_ref(*ph);
                                }
                            }
                        }
                        Ok(self.new_array(v))
                    }
                    None => Err(ExecError::Fatal("values on dead map".to_string())),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxGmapNextKey) => match args.as_slice() {
                [Value::Int(h), Value::Int(pos)] => {
                    if *pos < 0 {
                        return Ok(Value::Int(-1));
                    }
                    match self.gmaps.with(*h, |m| m.next_active_from(*pos as usize)) {
                        Some(Some(i)) => Ok(Value::Int(i as i64)),
                        Some(None) => Ok(Value::Int(-1)),
                        None => Err(ExecError::Fatal("next_key on dead map".to_string())),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxGmapKeyAt) => match args.as_slice() {
                [Value::Int(h), Value::Int(idx)] => {
                    if *idx < 0 {
                        return Ok(Value::Null);
                    }
                    match self.gmaps.with(*h, |m| m.key_at(*idx as usize)) {
                        Some(Some(v)) => Ok(self.shared(v)),
                        Some(None) => Ok(Value::Null),
                        None => Err(ExecError::Fatal("key_at on dead map".to_string())),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRegexCompile) => match args.as_slice() {
                [Value::Str(source), Value::Int(flags), Value::Int(size_limit), Value::Int(dfa_size_limit), Value::Int(nest_limit)] => {
                    Ok(Value::Int(crate::native::regex_compile_impl(
                        source,
                        *flags,
                        *size_limit,
                        *dfa_size_limit,
                        *nest_limit,
                    )))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRegexError) => Ok(Value::Str(std::sync::Arc::from(crate::native::regex_last_error_impl()))),
            Some(BuiltinId::RnxRegexFail) => match args.as_slice() {
                [Value::Str(message)] => Err(ExecError::Fatal(message.to_string())),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRegexFree) => match args.as_slice() {
                [Value::Int(id)] => {
                    crate::native::regex_free_impl(*id);
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRegexEscape) => match args.as_slice() {
                [Value::Str(text)] => Ok(Value::Str(std::sync::Arc::from(crate::native::regex_escape_impl(text)))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRegexIsMatch) => match args.as_slice() {
                [Value::Int(id), Value::Str(text)] => {
                    Ok(Value::Bool(crate::native::regex_is_match_impl(*id, text)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRegexCaptureCount) => match args.as_slice() {
                [Value::Int(id)] => Ok(Value::Int(crate::native::regex_capture_count_impl(*id))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRegexGroupNames) => match args.as_slice() {
                [Value::Int(id)] => {
                    let elems = crate::native::regex_group_names_impl(*id)
                        .into_iter()
                        .map(|s| Value::Str(std::sync::Arc::from(s)))
                        .collect();
                    Ok(self.new_array(elems))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRegexGroupIndex) => match args.as_slice() {
                [Value::Int(id), Value::Str(name)] => {
                    Ok(Value::Int(crate::native::regex_group_index_impl(*id, name)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRegexCapturesSpans) => match args.as_slice() {
                [Value::Int(id), Value::Str(text), Value::Int(from)] => {
                    let elems = crate::native::regex_captures_spans_impl(*id, text, *from)
                        .into_iter()
                        .map(Value::Int)
                        .collect();
                    Ok(self.new_array(elems))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRegexCaptureTexts) => match args.as_slice() {
                [Value::Int(id), Value::Str(text), Value::Int(from)] => {
                    let elems = crate::native::regex_capture_texts_impl(*id, text, *from)
                        .into_iter()
                        .map(|s| Value::Str(std::sync::Arc::from(s)))
                        .collect();
                    Ok(self.new_array(elems))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRegexReplace) => match args.as_slice() {
                [Value::Int(id), Value::Str(text), Value::Str(replacement), Value::Int(limit)] => {
                    Ok(Value::Str(std::sync::Arc::from(crate::native::regex_replace_impl(
                        *id,
                        text,
                        replacement,
                        *limit,
                    ))))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRegexSplit) => match args.as_slice() {
                [Value::Int(id), Value::Str(text), Value::Int(limit)] => {
                    let elems = crate::native::regex_split_impl(*id, text, *limit)
                        .into_iter()
                        .map(|s| Value::Str(std::sync::Arc::from(s)))
                        .collect();
                    Ok(self.new_array(elems))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxJsonParse) => match args.as_slice() {
                [Value::Str(s)] => {
                    match crate::native::json_tape::parse_tape(s.as_bytes()) {
                        Ok(doc) => self.json_from_tape(&doc, 0),
                        Err(e) => {
                            if e.is_depth {
                                Err(ExecError::Fatal("json max depth exceeded".to_string()))
                            } else {
                                Err(ExecError::Fatal(format!(
                                    "json parse error: {} at offset {}",
                                    e.msg, e.offset
                                )))
                            }
                        }
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxJsonParseErr) => match args.as_slice() {
                [Value::Str(s)] => {
                    let msg = match crate::native::json_tape::parse_tape(s.as_bytes()) {
                        Ok(_) => String::new(),
                        Err(e) => {
                            if e.is_depth {
                                "json max depth exceeded".to_string()
                            } else {
                                format!("json parse error: {} at offset {}", e.msg, e.offset)
                            }
                        }
                    };
                    Ok(Value::Str(std::sync::Arc::from(msg)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxJsonStringify) => match args.as_slice() {
                [v] => {
                    let mut out = String::new();
                    self.json_write(&mut out, v, 0)?;
                    Ok(Value::Str(std::sync::Arc::from(out)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxJsonStringifyInto) => match args.as_slice() {
                [v, Value::Int(handle), Value::Int(pos)] => {
                    let mut out = String::new();
                    self.json_write(&mut out, v, 0)?;
                    Ok(Value::Int(crate::native::bytes_write_string_impl(
                        *handle as usize as *mut u8,
                        *pos,
                        out.as_bytes(),
                    )))
                }
                _ => Err(ExecError::Fatal(
                    "__rnx_json_stringify_into(value, buf, pos) only".to_string(),
                )),
            },
            Some(BuiltinId::RnxJsonParseTyped) => match args.as_slice() {
                [Value::Str(text), Value::Str(desc)] => {
                    use crate::native::json_tape::{parse_typed, split_typed_desc};
                    let fields = split_typed_desc(desc);
                    match parse_typed(text.as_bytes(), &fields) {
                        Ok(slots) => {
                            let mut elems = Vec::with_capacity(slots.len());
                            for v in slots {
                                elems.push(self.typed_to_value(v)?);
                            }
                            Ok(self.new_array(elems))
                        }
                        Err(e) => {
                            if e.is_depth {
                                Err(ExecError::Fatal("json max depth exceeded".to_string()))
                            } else {
                                Err(ExecError::Fatal(format!(
                                    "json parse error: {} at offset {}",
                                    e.msg, e.offset
                                )))
                            }
                        }
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxJsonUnwrap) => match args.as_slice() {
                [Value::Pointer(h)] => {
                    if self.json_maps.contains(h) {
                        Ok(Value::Int(*h))
                    } else {
                        Err(ExecError::Fatal("json object expected".to_string()))
                    }
                }
                [Value::Int(h)] => {
                    if self.json_maps.contains(h) {
                        Ok(Value::Int(*h))
                    } else {
                        Err(ExecError::Fatal("json object expected".to_string()))
                    }
                }
                _ => Err(ExecError::Fatal("json object expected".to_string())),
            },
            Some(BuiltinId::RnxSyncAtomicGet) => match args.as_slice() {
                [Value::Int(id)] => Ok(Value::Int(unsafe { crate::native::rnx_sync_atomic_get(*id) })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxSyncAtomicSet) => match args.as_slice() {
                [Value::Int(id), Value::Int(v)] => {
                    unsafe { crate::native::rnx_sync_atomic_set(*id, *v) };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxSyncAtomicFetchAdd) => match args.as_slice() {
                [Value::Int(id), Value::Int(d)] => {
                    Ok(Value::Int(unsafe { crate::native::rnx_sync_atomic_fetch_add(*id, *d) }))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxSyncAtomicCas) => match args.as_slice() {
                [Value::Int(id), Value::Int(e), Value::Int(n)] => {
                    Ok(Value::Bool(unsafe { crate::native::rnx_sync_atomic_cas(*id, *e, *n) }))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPtrAtomicLoadI64) => match args.as_slice() {
                [a] => Ok(Value::Int(unsafe {
                    crate::native::rnx_ptr_atomic_load_i64(ptr_addr(a)?)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPtrAtomicStoreI64) => match args.as_slice() {
                [a, v] => match int_arg(v) {
                    Some(v) => {
                        unsafe { crate::native::rnx_ptr_atomic_store_i64(ptr_addr(a)?, v) };
                        Ok(Value::Null)
                    }
                    None => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPtrAtomicFetchAddI64) => match args.as_slice() {
                [a, v] => match int_arg(v) {
                    Some(d) => Ok(Value::Int(unsafe {
                        crate::native::rnx_ptr_atomic_fetch_add_i64(ptr_addr(a)?, d)
                    })),
                    None => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPtrAtomicCasI64) => match args.as_slice() {
                [a, e, n] => match (int_arg(e), int_arg(n)) {
                    (Some(e), Some(n)) => Ok(Value::Bool(unsafe {
                        crate::native::rnx_ptr_atomic_cas_i64(ptr_addr(a)?, e, n)
                    })),
                    _ => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPtrAtomicLoadI8) => match args.as_slice() {
                [a] => Ok(Value::Int(unsafe {
                    crate::native::rnx_ptr_atomic_load_i8(ptr_addr(a)?)
                })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPtrAtomicStoreI8) => match args.as_slice() {
                [a, v] => match int_arg(v) {
                    Some(v) => {
                        unsafe { crate::native::rnx_ptr_atomic_store_i8(ptr_addr(a)?, v) };
                        Ok(Value::Null)
                    }
                    None => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPtrAtomicFetchAddI8) => match args.as_slice() {
                [a, v] => match int_arg(v) {
                    Some(d) => Ok(Value::Int(unsafe {
                        crate::native::rnx_ptr_atomic_fetch_add_i8(ptr_addr(a)?, d)
                    })),
                    None => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPtrAtomicCasI8) => match args.as_slice() {
                [a, e, n] => match (int_arg(e), int_arg(n)) {
                    (Some(e), Some(n)) => Ok(Value::Bool(unsafe {
                        crate::native::rnx_ptr_atomic_cas_i8(ptr_addr(a)?, e, n)
                    })),
                    _ => Err(self.native_value_error(span)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxSyncChannelSend) => match args.as_slice() {
                [Value::Int(id), v] => {
                    crate::ichan::send(*id, v.clone(), self.heaps());
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxSyncChannelSendStr) => match args.as_slice() {
                [Value::Int(id), Value::Str(_)] => {
                    let v = args[1].clone();
                    crate::ichan::send(*id, v, self.heaps());
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxSyncChannelSendObj) => match args.as_slice() {
                [Value::Int(id), Value::Obj { .. }] => {
                    let v = args[1].clone();
                    let mut heaps = self.heaps();
                    heaps.retain_value(&v);
                    crate::ichan::send(*id, v, heaps);
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxSyncChannelSendArray) => match args.as_slice() {
                [Value::Int(id), Value::Array { .. }] => {
                    let v = args[1].clone();
                    let mut heaps = self.heaps();
                    heaps.retain_value(&v);
                    crate::ichan::send(*id, v, heaps);
                    Ok(Value::Null)
                }
                _ => Err(ExecError::Fatal(
                    "__rnx_sync_channel_send_array(id, val) only".to_string(),
                )),
            },
            Some(BuiltinId::RnxSyncChannelRecv) => match args.as_slice() {
                [Value::Int(id)] => {
                    let heaps = self.heaps();
                    Ok(crate::ichan::recv(*id, &heaps))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxSyncChannelTryRecv) => match args.as_slice() {
                [Value::Int(id)] => {
                    let heaps = self.heaps();
                    Ok(crate::ichan::try_recv(*id, &heaps).unwrap_or(Value::Int(-1)))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxSyncChannelLen) => match args.as_slice() {
                [Value::Int(id)] => Ok(Value::Int(crate::ichan::len(*id))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxSyncChannelDrop) => match args.as_slice() {
                [Value::Int(id)] => {
                    let heaps = self.heaps();
                    let mut failure: Option<ExecError> = None;
                    crate::ichan::drain(*id, &heaps, |v| {
                        if failure.is_none() {
                            if let Err(e) = self.drop_value(v) {
                                failure = Some(e);
                            }
                        }
                    });
                    match failure {
                        Some(e) => Err(e),
                        None => Ok(Value::Null),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxSyncEvict) => match args.as_slice() {
                [Value::Int(id)] => {
                    unsafe { crate::native::__rnx_sync_evict(*id) };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMutexLock) => match args.as_slice() {
                [Value::Int(id)] => {
                    unsafe { crate::native::rnx_mutex_lock(*id) };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMutexUnlock) => match args.as_slice() {
                [Value::Int(id)] => {
                    unsafe { crate::native::rnx_mutex_unlock(*id) };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMutexTryLock) => match args.as_slice() {
                [Value::Int(id)] => {
                    Ok(Value::Bool(unsafe { crate::native::rnx_mutex_try_lock(*id) }))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRwlockReadLock) => match args.as_slice() {
                [Value::Int(id)] => {
                    unsafe { crate::native::rnx_rwlock_read_lock(*id) };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRwlockReadUnlock) => match args.as_slice() {
                [Value::Int(id)] => {
                    unsafe { crate::native::rnx_rwlock_read_unlock(*id) };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRwlockWriteLock) => match args.as_slice() {
                [Value::Int(id)] => {
                    unsafe { crate::native::rnx_rwlock_write_lock(*id) };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRwlockWriteUnlock) => match args.as_slice() {
                [Value::Int(id)] => {
                    unsafe { crate::native::rnx_rwlock_write_unlock(*id) };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRwlockTryReadLock) => match args.as_slice() {
                [Value::Int(id)] => {
                    Ok(Value::Bool(unsafe { crate::native::rnx_rwlock_try_read_lock(*id) }))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxRwlockTryWriteLock) => match args.as_slice() {
                [Value::Int(id)] => {
                    Ok(Value::Bool(unsafe { crate::native::rnx_rwlock_try_write_lock(*id) }))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxCondvarWait) => match args.as_slice() {
                [Value::Int(cv), Value::Int(m)] => {
                    unsafe { crate::native::rnx_condvar_wait(*cv, *m) };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxCondvarWaitTimeout) => match args.as_slice() {
                [Value::Int(cv), Value::Int(m), Value::Int(ms)] => {
                    Ok(Value::Bool(unsafe { crate::native::rnx_condvar_wait_timeout(*cv, *m, *ms) }))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxCondvarNotifyOne) => match args.as_slice() {
                [Value::Int(id)] => {
                    unsafe { crate::native::rnx_condvar_notify_one(*id) };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxCondvarNotifyAll) => match args.as_slice() {
                [Value::Int(id)] => {
                    unsafe { crate::native::rnx_condvar_notify_all(*id) };
                    Ok(Value::Null)
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxFutureStart) => match args.as_slice() {
                [Value::Int(poll), Value::Int(done), Value::Int(ptr), Value::Int(pf), Value::Int(df)] => {
                    Ok(Value::Int(unsafe {
                        crate::native::__rnx_future_start(*poll, *done, *ptr, *pf, *df)
                    }))
                }
                _ => Ok(Value::Int(-1)),
            },
            Some(BuiltinId::RnxFuturePoll) => match args.as_slice() {
                [Value::Int(id)] => {
                    Ok(Value::Int(unsafe { crate::native::__rnx_future_poll(*id) }))
                }
                _ => Ok(Value::Int(-1)),
            },
            Some(BuiltinId::RnxFutureCancel) => match args.as_slice() {
                [Value::Int(id)] => {
                    Ok(Value::Int(unsafe { crate::native::__rnx_future_cancel(*id) }))
                }
                _ => Ok(Value::Int(-1)),
            },
            Some(BuiltinId::RnxSchedRegister) | Some(BuiltinId::RnxSchedRegister3) => match args.as_slice() {
                [Value::Closure(_)] => {
                    let box_ptr = unsafe { crate::native::rnx_closure_new(0, 0) } as u64;
                    if box_ptr == 0 {
                        return Ok(Value::Int(-1));
                    }
                    let task = if name == "__rnx_sched_register3" {
                        unsafe { crate::native::__rnx_sched_register3(box_ptr) }
                    } else {
                        unsafe { crate::native::__rnx_sched_register(box_ptr) }
                    };
                    unsafe { crate::native::rnx_closure_release(box_ptr as *mut u8) };
                    if task > 0 {
                        let owner = sched_owner();
                        // Bridge retain: scheduler-held captures must outlive
                        // local drops while the task is pending. They are
                        // deliberately not released at drain: later stages
                        // reach the same objects through signal values and
                        // handler closures with no arena retain counted here,
                        // so releasing at drain deinits objects still in use.
                        if let Value::Closure(c) = &args[0] {
                            for cap in &c.captures {
                                let cap = cap.clone();
                                let _ = self.shared(cap);
                            }
                        }
                        SCHED_TASKS
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(box_ptr, (task, args[0].clone(), owner));
                        SCHED_BY_ID
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(task, box_ptr);
                        crate::native::set_task_owner(task, owner);
                    }
                    Ok(Value::Int(task))
                }
                _ => Ok(Value::Int(-1)),
            },
            Some(BuiltinId::RnxSchedSignal) => match args.as_slice() {
                [Value::Int(task), value, Value::Int(err)] => {
                    let raw = sched_store_value(self, value);
                    let result = unsafe {
                        crate::native::__rnx_sched_signal(*task, raw, *err)
                    };
                    if result == 0 {
                        SCHED_VALUE_TOKENS
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(raw, (*task, sched_owner()));
                    } else {
                        let stored = SCHED_VALUES
                            .lock()
                            .ok()
                            .and_then(|mut values| values.remove(&raw));
                        if let Some(stored) = stored {
                            let _ = self.drop_value(stored);
                        }
                    }
                    Ok(Value::Int(result))
                }
                _ => Ok(Value::Int(-1)),
            },
            Some(BuiltinId::RnxSchedSignalError) => match args.as_slice() {
                [Value::Int(task), value, Value::Int(err), Value::Int(error)] => {
                    let raw = sched_store_value(self, value);
                    let result = unsafe {
                        crate::native::__rnx_sched_signal_error(*task, raw, *err, *error)
                    };
                    if result == 0 {
                        SCHED_VALUE_TOKENS
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(raw, (*task, sched_owner()));
                    } else {
                        let stored = SCHED_VALUES
                            .lock()
                            .ok()
                            .and_then(|mut values| values.remove(&raw));
                        if let Some(stored) = stored {
                            let _ = self.drop_value(stored);
                        }
                    }
                    Ok(Value::Int(result))
                }
                _ => Ok(Value::Int(-1)),
            },
            Some(BuiltinId::RnxSchedAfter) => match args.as_slice() {
                [Value::Int(task), Value::Int(ms), value, Value::Int(err)] => {
                    let raw = sched_store_value(self, value);
                    let result = unsafe {
                        crate::native::__rnx_sched_after(*task, *ms, raw, *err)
                    };
                    if result > 0 {
                        SCHED_VALUE_TOKENS
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(raw, (*task, sched_owner()));
                    } else {
                        let stored = SCHED_VALUES
                            .lock()
                            .ok()
                            .and_then(|mut values| values.remove(&raw));
                        if let Some(stored) = stored {
                            let _ = self.drop_value(stored);
                        }
                    }
                    Ok(Value::Int(result))
                }
                _ => Ok(Value::Int(-1)),
            },
            Some(BuiltinId::RnxSchedCancel) => match args.as_slice() {
                [Value::Int(id)] => {
                    if let Some(box_ptr) = SCHED_BY_ID.lock().unwrap_or_else(|e| e.into_inner()).remove(id) {
                        SCHED_TASKS
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&box_ptr);
                    }
                    sched_forget_value_tokens_for_task(self, *id);
                    let result = unsafe { crate::native::__rnx_sched_cancel(*id) };
                    Ok(Value::Int(result))
                }
                _ => Ok(Value::Int(-1)),
            },
            Some(BuiltinId::RnxSchedPoke) => {
                Ok(Value::Int(unsafe { crate::native::__rnx_sched_poke() }))
            }
            Some(BuiltinId::RnxSchedWaitActivity) => match args.as_slice() {
                [Value::Int(ms)] => {
                    Ok(Value::Int(unsafe { crate::native::__rnx_sched_wait_activity(*ms) }))
                }
                _ => Ok(Value::Int(0)),
            },
            Some(BuiltinId::RnxSchedDrain) => match args.as_slice() {
                [Value::Int(max)] => {
                    let mut count = 0i64;
                    let owner = sched_owner();
                    while count < *max {
                        let Some(call) = crate::native::take_native_calls_for(1, owner)
                            .into_iter()
                            .next()
                        else {
                            break;
                        };
                        let entry = SCHED_TASKS
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&call.box_ptr);
                        let mut retained_value = None;
                        let value = if call.raw_int {
                            Value::Int(call.value as i64)
                        } else {
                            sched_forget_value_token(call.value);
                            match SCHED_VALUES.lock().ok().and_then(|mut m| m.remove(&call.value)) {
                                Some(stored) => {
                                    retained_value = Some(stored.clone());
                                    stored
                                }
                                None => sched_value_from_raw(call.value),
                            }
                        };
                        if let Some((task, Value::Closure(c), _)) = entry {
                            SCHED_BY_ID
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&task);
                            let mut argv = vec![value, Value::Int(call.err)];
                            if call.with_error {
                                argv.push(Value::Int(call.error));
                            }
                            argv.extend(c.captures.iter().cloned());
                            let _ = self.run_fn_public(c.func, argv);
                        }
                        if let Some(stored) = retained_value {
                            let _ = self.drop_value(stored);
                        }
                        unsafe {
                            crate::native::rnx_closure_release(call.box_ptr as *mut u8);
                            if !call.raw_int {
                                crate::native::rnx_any_release(call.value);
                            }
                        }
                        count += 1;
                    }
                    Ok(Value::Int(count))
                }
                _ => Ok(Value::Int(-1)),
            },
            Some(BuiltinId::RnxBarrierWait) => match args.as_slice() {
                [Value::Int(id), Value::Int(n)] => {
                    Ok(Value::Bool(unsafe { crate::native::rnx_barrier_wait(*id, *n) }))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxDebugLiveCount) => match args.as_slice() {
                [] => Ok(Value::Int(
                    self.arena.live_count() as i64 + self.arrays.live_count() as i64,
                )),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxThreadJoinVal) => match args.as_slice() {
                [Value::Int(t)] => match crate::threads::join_value(*t) {
                    Ok((v, output)) => {
                        self.output.extend(output);
                        Ok(v)
                    }
                    Err(m) => Err(ExecError::Fatal(m)),
                },
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxThreadJoinErr) => match args.as_slice() {
                [Value::Int(t)] => Ok(Value::Str(std::sync::Arc::from(crate::threads::join_error_text(*t)))),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxTaskAwaitVal) => match args.as_slice() {
                [Value::Pointer(h)] => {
                    let tag = unsafe { crate::native::rnx_task_tag(*h as *mut u8) };
                    let raw = unsafe { crate::native::rnx_task_await_val(*h as *mut u8) };
                    let payload = unsafe { crate::native::rnx_any_unbox(raw) };
                    unsafe { crate::native::rnx_any_release(raw) };
                    Ok(match tag {
                        1 => Value::Bool(payload != 0),
                        2 => Value::Float(f64::from_bits(payload), lir::instr::FloatKind::Strict),
                        3 => {
                            let s = crate::native::native_str(payload as *const u8);
                            unsafe { crate::native::rnx_str_free(payload as *mut u8) };
                            Value::Str(std::sync::Arc::from(s))
                        }
                        6 => Value::Null,
                        _ => Value::Int(payload as i64),
                    })
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxTaskAwaitErr) => match args.as_slice() {
                [Value::Pointer(h)] => {
                    let p = unsafe { crate::native::rnx_task_await_err(*h as *mut u8) };
                    Ok(Value::Str(std::sync::Arc::from(crate::native::native_str(p))))
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPoolNew) => match args.as_slice() {
                [Value::Int(w)] => Ok(Value::Pointer(unsafe { crate::native::rnx_pool_new(*w) })),
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxMathSqrt) | Some(BuiltinId::RnxMathSin)
            | Some(BuiltinId::RnxMathCos) | Some(BuiltinId::RnxMathTan)
            | Some(BuiltinId::RnxMathAtan2) | Some(BuiltinId::RnxMathPow)
            | Some(BuiltinId::RnxMathFloor) | Some(BuiltinId::RnxMathCeil)
            | Some(BuiltinId::RnxMathRound) | Some(BuiltinId::RnxMathLog) => {
                math_builtin(name, args)
            }
            _ if name.starts_with("__rnx_math_") => math_builtin(name, args),
            Some(BuiltinId::RnxFloatNan) => match args.as_slice() {
                [] => Ok(Value::Float(
                    f64::from_bits(crate::native::CANONICAL_NAN_BITS),
                    lir::instr::FloatKind::Strict,
                )),
                _ => Err(ExecError::Fatal("`Float.nan` takes no args".to_string())),
            },
            Some(BuiltinId::RnxFloatToBits) => match args.as_slice() {
                [Value::Float(f, _)] => Ok(Value::Int(f.to_bits() as i64)),
                _ => Err(ExecError::Fatal("`toBits` needs a Float receiver".to_string())),
            },
            Some(BuiltinId::RnxFloatFromBits) => match args.as_slice() {
                [Value::Int(b)] => Ok(Value::Float(
                    f64::from_bits(*b as u64),
                    lir::instr::FloatKind::Strict,
                )),
                _ => Err(ExecError::Fatal("`Float.fromBits` needs an Int argument".to_string())),
            },
            Some(BuiltinId::RnxFloat32ToBits) => match args.as_slice() {
                [Value::Float(f, _)] => Ok(Value::Int((*f as f32).to_bits() as i64)),
                _ => Err(ExecError::Fatal("`toBits` needs a Float32 receiver".to_string())),
            },
            Some(BuiltinId::RnxFloat32FromBits) => match args.as_slice() {
                [Value::Int(b)] => Ok(Value::Float(
                    f32::from_bits(*b as u32) as f64,
                    lir::instr::FloatKind::Strict,
                )),
                _ => {
                    Err(ExecError::Fatal("`Float32.fromBits` needs an Int argument".to_string()))
                }
            },
            Some(BuiltinId::RnxFloat32ToStr) => match args.as_slice() {
                [Value::Float(f, _)] => Ok(Value::Str(std::sync::Arc::from(format!(
                    "{}",
                    *f as f32
                )))),
                _ => Err(ExecError::Fatal("`toString` needs a Float32 receiver".to_string())),
            },
            Some(BuiltinId::RnxFloatFma) => match args.as_slice() {
                [Value::Float(a, _), Value::Float(b, _), Value::Float(c, _)] => Ok(Value::Float(
                    a.mul_add(*b, *c),
                    lir::instr::FloatKind::Strict,
                )),
                _ => Err(ExecError::Fatal("`Float.fma` needs 3 Float arguments".to_string())),
            },            Some(BuiltinId::RnxPrngSeed) => match args.as_slice() {
                [Value::Array { id }, Value::Int(seed)] => {
                    let s = crate::native::prng_seed_state(*seed as u64);
                    let wrote = self.arrays.with_live(*id, |live| {
                        if live.elems.len() < 4 {
                            return false;
                        }
                        for (i, w) in s.iter().enumerate() {
                            live.elems[i] = Value::Int(*w as i64);
                        }
                        true
                    });
                    match wrote {
                        Some(true) => Ok(Value::Null),
                        Some(false) => {
                            Err(ExecError::Fatal("prng state needs 4 slots".to_string()))
                        }
                        None => Err(ExecError::Fatal("prng seed of dead array".to_string())),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            Some(BuiltinId::RnxPrngNext) => match args.as_slice() {
                [Value::Array { id }] => {
                    let step: Option<Result<u64, &'static str>> =
                        self.arrays.with_live(*id, |live| {
                            if live.elems.len() < 4 {
                                return Err("prng state needs 4 slots");
                            }
                            let mut s = [0u64; 4];
                            for (i, w) in s.iter_mut().enumerate() {
                                match live.elems[i] {
                                    Value::Int(v) => *w = v as u64,
                                    _ => return Err("prng state must hold ints"),
                                }
                            }
                            let out = crate::native::xoshiro_next(&mut s);
                            for (i, w) in s.iter().enumerate() {
                                live.elems[i] = Value::Int(*w as i64);
                            }
                            Ok(out)
                        });
                    match step {
                        Some(Ok(out)) => Ok(Value::Int(out as i64)),
                        Some(Err(m)) => Err(ExecError::Fatal(m.to_string())),
                        None => Err(ExecError::Fatal("prng next of dead array".to_string())),
                    }
                }
                _ => Err(self.native_value_error(span)),
            },
            _ => Err(ExecError::Fatal(format!("unknown builtin `{name}`"))),
        }
    }


    pub(super) fn shared(&mut self, v: Value) -> Value {        match &v {
            Value::Obj { slot, .. } => self.arena.retain(*slot),
            Value::Array { id } => self.arrays.retain(*id),
            Value::Enum(ev) => {
                for p in ev.payload.iter() {
                    let p = p.clone();
                    let _ = self.shared(p);
                }
                return v;
            }
            Value::Struct { .. } => {
                return v;
            }
            Value::Closure(c) => {
                let heap = c.captures.iter().any(|cap| {
                    matches!(
                        cap,
                        Value::Obj { .. }
                            | Value::Array { .. }
                            | Value::Enum { .. }
                            | Value::Struct { .. }
                            | Value::Closure(_)
                    )
                });
                if !heap {
                    return v;
                }
                let mut caps = Vec::with_capacity(c.captures.len());
                for cap in &c.captures {
                    caps.push(self.shared(cap.clone()));
                }
                return Value::Closure(std::sync::Arc::new(crate::value::ClosureVal {
                    func: c.func,
                    captures: caps,
                    decay: c.decay,
                    decay_this: c.decay_this,
                }));
            }
            _ => {}
        }
        v
    }


    pub(super) fn to_error(&self, v: Value) -> Value {
        match v {
            Value::Error(_) => v,
            Value::Obj { .. } | Value::Struct { .. } => v,
            Value::Int(_)
            | Value::Float(_, _)
            | Value::Bool(_)
            | Value::Str(_)
            | Value::Null => v,
            other => {
                let tag = other.type_tag(self.module);
                let message = other.display();
                Value::Error(std::sync::Arc::new(ErrorVal { tag, message }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_table_resolves_every_builtin_name() {
        assert_eq!(BUILTIN_NAMES.len(), 380);
        for (name, id) in BUILTIN_NAMES {
            assert_eq!(builtin_id(name), Some(*id), "builtin {name}");
            assert_eq!(
                BUILTIN_NAMES.iter().filter(|(n, _)| n == name).count(),
                1,
                "duplicate builtin {name}"
            );
        }
        assert_eq!(builtin_id(""), None);
        assert_eq!(builtin_id("__rnx_no_such_builtin"), None);
        assert_eq!(builtin_id("streq "), None);
    }
}

//! Tests littlefs under brownout power cuts.

#[cfg(test)]
mod tests {
    use core::ffi::{CStr, c_char, c_int, c_void};
    use core::slice;
    use std::collections::BTreeMap;
    use std::ffi::CString;
    use std::time::Instant;

    use brownout::c::CFlash;
    use brownout::{Changes, Flash, Runner};

    type Nor = Flash<1, 16, 512>;
    type Files = BTreeMap<String, Vec<u8>>;

    const OPEN_CREATE_EXCL: c_int = 0x0302;
    const OPEN_TRUNCATE: c_int = 0x0402;

    #[repr(C)]
    struct RawFilesystem {
        _private: [u8; 0],
    }
    type EntryFunction = unsafe extern "C" fn(*mut c_void, *const c_char, *const u8, usize);

    unsafe extern "C" {
        fn lfs_brownout_format(flash: *const CFlash<'_>) -> c_int;
        fn lfs_brownout_mount(flash: *const CFlash<'_>, error: *mut c_int) -> *mut RawFilesystem;
        fn lfs_brownout_unmount(state: *mut RawFilesystem);
        fn lfs_brownout_open(state: *mut RawFilesystem, path: *const c_char, flags: c_int)
        -> c_int;
        fn lfs_brownout_write(
            state: *mut RawFilesystem,
            data: *const u8,
            length: usize,
            close: c_int,
        ) -> c_int;
        fn lfs_brownout_rename(
            state: *mut RawFilesystem,
            old_path: *const c_char,
            new_path: *const c_char,
        ) -> c_int;
        fn lfs_brownout_remove(state: *mut RawFilesystem, path: *const c_char) -> c_int;
        fn lfs_brownout_read_all(
            state: *mut RawFilesystem,
            callback: EntryFunction,
            context: *mut c_void,
        ) -> c_int;
    }

    fn status(code: c_int) -> Result<(), c_int> {
        if code == 0 { Ok(()) } else { Err(code) }
    }

    struct Mounted(*mut RawFilesystem);
    impl Drop for Mounted {
        fn drop(&mut self) {
            // SAFETY: `self.0` was returned by `lfs_brownout_mount` and is freed once here.
            unsafe { lfs_brownout_unmount(self.0) };
        }
    }

    fn mount_and<T>(
        flash: &mut Nor,
        use_it: impl FnOnce(&mut Mounted) -> Result<T, c_int>,
    ) -> Result<T, c_int> {
        let callbacks = flash.c_flash();
        let mut error = 0;
        // SAFETY: `callbacks` stays pinned on the stack until `mounted` drops.
        let state = unsafe { lfs_brownout_mount(&callbacks, &mut error) };
        if state.is_null() {
            return Err(error);
        }
        let mut mounted = Mounted(state);
        use_it(&mut mounted)
    }

    fn c_str(text: &str) -> CString {
        CString::new(text).expect("string without null bytes")
    }

    fn open(filesystem: &mut Mounted, path: &str, flags: c_int) -> Result<(), c_int> {
        let path = c_str(path);
        // SAFETY: `filesystem.0` is a live mount and `path` is null-terminated.
        status(unsafe { lfs_brownout_open(filesystem.0, path.as_ptr(), flags) })
    }

    fn write(filesystem: &mut Mounted, data: &[u8], close: bool) -> Result<(), c_int> {
        // SAFETY: `filesystem.0` is a live mount and `data` is valid for `data.len()` bytes.
        status(unsafe {
            lfs_brownout_write(filesystem.0, data.as_ptr(), data.len(), c_int::from(close))
        })
    }

    fn read_all(filesystem: &mut Mounted) -> Result<Files, c_int> {
        unsafe extern "C" fn push(
            context: *mut c_void,
            name: *const c_char,
            data: *const u8,
            length: usize,
        ) {
            // SAFETY: `context` points to `files`, `name` is valid UTF-8, and `data` has `length` bytes.
            let (files, name, bytes) = unsafe {
                (
                    &mut *context.cast::<Files>(),
                    CStr::from_ptr(name).to_str().expect("UTF-8").to_owned(),
                    if length == 0 {
                        Vec::new()
                    } else {
                        slice::from_raw_parts(data, length).to_vec()
                    },
                )
            };
            assert!(files.insert(name, bytes).is_none(), "duplicate file entry");
        }
        let mut files = Files::new();
        // SAFETY: `filesystem.0` is live and `files` outlives the call.
        status(unsafe { lfs_brownout_read_all(filesystem.0, push, (&raw mut files).cast()) })?;
        Ok(files)
    }

    fn overwrite(
        filesystem: &mut Mounted,
        changes: &mut Changes<Files>,
        name: &str,
        data: &[u8],
    ) -> Result<(), c_int> {
        changes.change(
            |model| {
                model.insert(name.to_owned(), data.to_vec());
            },
            || {
                open(filesystem, name, OPEN_TRUNCATE)?;
                write(filesystem, data, true)
            },
        )
    }

    #[test]
    fn littlefs_survives_power_cuts() {
        let mut initial = Nor::new(32).write_once();
        let callbacks = initial.c_flash();
        // SAFETY: `callbacks` lives for this synchronous format call.
        status(unsafe { lfs_brownout_format(&callbacks) }).expect("format");
        mount_and(&mut initial, |filesystem| {
            open(filesystem, "probe", OPEN_CREATE_EXCL)?;
            write(filesystem, b"init", true)
        })
        .expect("probe");

        let large: Vec<u8> = (0..600_u32).map(|i| (i % 251) as u8).collect();
        let started = Instant::now();
        let report = Runner::new(initial).second_cut().limit(10_000).run(
            |flash, changes: &mut Changes<Files>| {
                changes.assume(BTreeMap::from([("probe".to_owned(), b"init".to_vec())]));
                mount_and(flash, |filesystem| {
                    changes.change(
                        |model| {
                            model.insert("alpha".into(), vec![]);
                        },
                        || open(filesystem, "alpha", OPEN_CREATE_EXCL),
                    )?;
                    changes.change(
                        |model| {
                            model.insert("alpha".into(), b"one".into());
                        },
                        || write(filesystem, b"one", false),
                    )?;
                    changes.change(
                        |model| {
                            model.insert("alpha".into(), b"onetwo".into());
                        },
                        || write(filesystem, b"two", true),
                    )?;
                    changes.change(
                        |model| {
                            model.insert("temporary".into(), vec![]);
                        },
                        || open(filesystem, "temporary", OPEN_CREATE_EXCL),
                    )?;
                    changes.change(
                        |model| {
                            model.insert("temporary".into(), large.clone());
                        },
                        || write(filesystem, &large, true),
                    )?;
                    let (temporary, alpha, beta) =
                        (c_str("temporary"), c_str("alpha"), c_str("beta"));
                    changes.change(
                        |model| {
                            let content = model.remove("temporary").unwrap();
                            model.insert("alpha".into(), content);
                        },
                        || {
                            // SAFETY: `filesystem.0` is live and both paths are null-terminated.
                            status(unsafe {
                                lfs_brownout_rename(
                                    filesystem.0,
                                    temporary.as_ptr(),
                                    alpha.as_ptr(),
                                )
                            })
                        },
                    )?;
                    overwrite(filesystem, changes, "alpha", b"fresh")?;
                    changes.change(
                        |model| {
                            let content = model.remove("alpha").unwrap();
                            model.insert("beta".into(), content);
                        },
                        || {
                            // SAFETY: `filesystem.0` is live and both paths are null-terminated.
                            status(unsafe {
                                lfs_brownout_rename(filesystem.0, alpha.as_ptr(), beta.as_ptr())
                            })
                        },
                    )?;
                    changes.change(
                        |model| {
                            model.remove("beta");
                        },
                        // SAFETY: `filesystem.0` is live and `beta` is null-terminated.
                        || status(unsafe { lfs_brownout_remove(filesystem.0, beta.as_ptr()) }),
                    )
                })
            },
            |flash, changes| {
                mount_and(flash, |filesystem| {
                    changes.verify(read_all(filesystem)?);
                    overwrite(filesystem, changes, "probe", b"ok")
                })
            },
        );
        println!("{report}\n  elapsed: {:.2?}", started.elapsed());
        report.assert_ok();
    }
}

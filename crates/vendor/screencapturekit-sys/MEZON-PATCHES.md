# Local patches to screencapturekit-sys 0.2.8

Source: crates.io screencapturekit-sys 0.2.8, MIT OR Apache-2.0.

- `stream:didStopWithError:` reads the `NSError` code and exposes it through
  `stream_error_handler::stop_error_code()` while the stream's error handler runs. Upstream drops
  the error, so callers could not tell "the user pressed Stop Sharing in the macOS menu bar"
  (`SCStreamErrorUserStopped`, -3817) from a capture failure, and zed-scap restarted the capture
  after a user stop (MEZON-1427).
- The `test_fps` example target was removed from `Cargo.toml` because the examples are not vendored.

The workspace patches this crate locally without changing its version or dependencies.

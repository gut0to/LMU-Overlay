# Release plan

- [x] Establish the baseline, source boundary and recorded failures.
- [x] Repair the test compilation and update lap fixtures without weakening the
  minimum coverage check; add a partial-reference regression.
- [x] Correct installation instructions and add release checksums.
- [x] Run workspace and frontend tests and static checks. See
  [TESTING.md](TESTING.md) for results and remaining packaging checks.
- [ ] Verify the final installer and its matching overlay executable.
- [ ] Compare the installed LMU header with the parser and run
  [live-smoke-test.md](live-smoke-test.md), including reconnect, session changes,
  widget values, focus and monitor/DPI changes.
- [ ] Install and uninstall on a clean supported Windows machine; verify both
  artifacts and checksums.
- [ ] Measure CPU, memory and resource use during comparable driving and
  extended sessions. Record hardware, duration and method.
- [ ] Capture real screenshots and video, review release notes, choose a new
  version and only then publish.

The existing manifests are version 1.0.5 and local tags include v1.0.5.
A future patch version should be chosen after checking remote tags and releases;
this work does not create a tag or publish a release.

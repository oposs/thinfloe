- An upgrade of a ThinFloe stick writes the new release to the stick while
  it downloads, so it takes about as long as the download alone, and it no
  longer needs as much free RAM as the release. The release server must
  report the size of each file; if it does not, the upgrade stops before the
  stick changes.
- When the stick has room for two releases, the previous release in
  `tl.old` stays until the new one is complete. On a stick without that
  room it is now removed before the download, so a failed download leaves no
  previous release to fall back to; before, it was removed only after a
  complete download.
- An upgrade whose download fails or is cancelled now drops an upgrade that
  was already staged on the stick, and the stick starts its current release.

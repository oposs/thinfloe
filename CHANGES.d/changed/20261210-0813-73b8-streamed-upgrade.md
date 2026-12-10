- An upgrade of a ThinFloe stick writes the new release to the stick while
  it downloads, so it takes about as long as the download alone, and it no
  longer needs about 800 MB of free RAM. The release server must report the
  size of each file; if it does not, the upgrade stops before the stick
  changes.
- When the stick has room for both, the previous release in `tl.old` stays
  on the stick until the new one is complete.

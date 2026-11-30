- A stick or card pulled while the system could not unmount it vanished
  from the Eject tile although it was still mounted. It now stays in the
  Eject tile while it is mounted, so it can still be ejected, and the
  journal of `thinfloe-automount@<device>.service` shows "umount -l …
  failed". (#104)

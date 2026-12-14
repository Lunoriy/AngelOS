# Changelog

All notable changes to AngelOS are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## Unreleased

### Added

- angelfs: a host fault-injecting block device, a crash matrix that cuts every sector write of seven transactions three ways (3981 injection points), deterministic parser fuzzing over 1800 images, and the offline checker `angelfs-fsck`, so the commit protocol is tested against a power cut instead of being asserted (WP-16-ANGELFS-CRASH).

# Disposable Distro Container Tests

These Containerfiles verify `material-showcase` installation, dependency detection,
manifest integrity, interrupted-install rollback, and clean uninstallation on clean
Arch, Fedora, Debian, and Ubuntu images without modifying your host system.

## Running with Podman or Docker

```bash
# Build release binary first
cargo build --release --no-default-features

# Test Arch Linux
podman build -f tests/containers/Containerfile.arch -t showcase-test-arch .
podman run --rm showcase-test-arch

# Test Fedora
podman build -f tests/containers/Containerfile.fedora -t showcase-test-fedora .
podman run --rm showcase-test-fedora

# Test Debian 13 (Trixie)
podman build -f tests/containers/Containerfile.debian -t showcase-test-debian .
podman run --rm showcase-test-debian

# Test Ubuntu 24.04 LTS
podman build -f tests/containers/Containerfile.ubuntu -t showcase-test-ubuntu .
podman run --rm showcase-test-ubuntu
```

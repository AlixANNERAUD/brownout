# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- A simulated NOR flash with the blocking and asynchronous `embedded-storage` traits.
- Fault models: cut, torn operation, partial bits, unstable bits, worn block and bit flip.
- A runner that cuts the power at each write and erase, with an optional second cut during the
  recovery, a case limit, a seeded sample and a replay through `BROWNOUT_CASE`.
- `read`, `write` and `erase` callbacks for C code.

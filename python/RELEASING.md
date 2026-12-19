# Releasing resinten-mud

The [Python package workflow](https://github.com/resinten/mud-engine/actions/workflows/python.yml)
builds binary wheels and a source distribution. Normal pushes, pull requests
and manual runs with an empty version only build and test. Download and
extract the **python-dist** artifact. From that folder install the wheel with

```sh
python -m pip install --no-index --only-binary=:all: --find-links . resinten-mud
```

## Before making the first public release

1. Confirm the PyPI name is available and decide which license to grant.
   No license is assumed. Publishing the source distribution makes the Rust
   engine source public even when the repository is private. Review the
   archive contents before publishing.
2. In your PyPI account, add a pending GitHub Trusted Publisher for project
   `resinten-mud`, owner `resinten`, repository `mud-engine`, workflow
   `python.yml`, environment `pypi`. For an existing project, configure
   this publisher in the project's settings instead.
3. Configure the GitHub environment `pypi` for main and add a required
   reviewer if available. No stored API token is needed.

## Publish an approved version

Set the version in `python/Cargo.toml` and refresh its lockfile with
`cargo check --manifest-path python/Cargo.toml`. Commit both. Review the
build-only artifacts from main. In **Actions → Python package → Run workflow**
choose main and enter the exact version, for example `0.1.0`. This rebuilds,
checks and publishes the three wheels and source archive to **public PyPI**.
PyPI files cannot be replaced. Use a fresh version for subsequent releases.

## Local checks

From the repository root with a fresh virtual environment and stable Rust:

```sh
python -m pip install .
python -m unittest discover -s python/tests -v
```

The Python crate has its own lockfile and links the core without the
terminal or debug server. Changes to core dependencies may require updating
both lockfiles. The CLI and Godot build remain independent of Python.

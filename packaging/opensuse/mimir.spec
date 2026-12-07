#
# spec file for package mimir
#
# Copyright (c) 2026 SUSE LLC and contributors
#
# All modifications and additions to the file contributed by third parties
# remain the property of their copyright owners, unless otherwise agreed
# upon. The license for this file, and modifications and additions to the
# file, is the same license as for the pristine package itself (unless the
# license for the pristine package is not an Open Source License, in which
# case the license is the MIT License). An "Open Source License" is a
# license that conforms to the Open Source Definition (Version 1.9)
# published by the Open Source Initiative.

# Please submit bugfixes or comments via http://bugs.opensuse.org/
#

Name:           mimir
Version:        0.7.2
Release:        0
Summary:        Generate architecture, domain and dependency documentation from projects
License:        MIT
URL:            https://github.com/jjba23/mimir
Source0:        %{name}-%{version}.tar.gz
BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  rust

%description
Mimir reads a directory of projects and writes, as Markdown, styled HTML,
Mermaid diagrams, SVG images and videos, what each project is: its modules and
public API, its dependencies and their version drift, its architecture and
design patterns, its external systems and domain language, and the relations
between projects that share a dependency or a word.

It is one static binary.  The analysis is heuristic and static -- regular
expressions and paren matching over source files, manifests, OpenAPI documents
and Org notes -- and the pages are converted in-process, so there is no pandoc
in the loop.  Chrome and ffmpeg are optional: with them the run also renders
explainer videos, and without them every page is still written.

%prep
%autosetup

%build
# rpm 4.20 and later extract into a per-package build directory and leave the
# working directory there; older versions leave it one level above.
[ -d %{name}-%{version} ] && cd %{name}-%{version} || true

# `cargo build' fetches crates.io, which an OBS build cannot reach: vendor the
# registry (the cargo_vendor service, or cargo vendor plus a .cargo/config.toml
# source replacement) and add --offline to this command and to %check.
cargo build --release --locked --bin mimir

%check
# rpm 4.20 and later extract into a per-package build directory and leave the
# working directory there; older versions leave it one level above.
[ -d %{name}-%{version} ] && cd %{name}-%{version} || true

# The suite writes its atlases into temporary directories and asks for the home
# directory, which it refuses to wipe: without one, that refusal fails the run.
export HOME="$PWD"
cargo test --locked

%install
# rpm 4.20 and later extract into a per-package build directory and leave the
# working directory there; older versions leave it one level above.
[ -d %{name}-%{version} ] && cd %{name}-%{version} || true

# One installer for every recipe: scripts/install.sh stages the binary, the
# documents and the licence.
scripts/install.sh --prefix /usr --destdir %{buildroot} --no-build

%files
%license %{_datadir}/licenses/%{name}/LICENSE
%{_datadir}/doc/%{name}
%{_bindir}/mimir

%changelog
* Mon Dec 07 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.7.2
- Pin Guix master, and relock the flake inputs.
* Wed Dec 02 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.7.1
- Builds against Guix master at ecbebf72; nothing else changed.
* Mon Nov 30 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.7.0
- Rust, Markdown and Org scanners: Cargo workspaces and source types, document structure and glossary definitions, terminology now explained where it is used, and optional model-assisted notes via --llm (off by default, cached, labelled, never fatal). The full list is in NEWS.org.
* Mon Nov 30 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.6.0
- Renamed to Mimir, after the Norse keeper of the well of wisdom. The crate, library and binary are mimir; the default output is ~/Documents/mimir, the cache ~/.cache/mimir, the marker .mimir and the environment MIMIR_OFFLINE / MIMIR_CACHE_DIR; the repository is github.com/jjba23/mimir. Upgrade by installing the mimir package: an old ~/Documents/work-atlas is left untouched, and WORK_ATLAS_* variables are no longer read.
* Mon Nov 30 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.5.0
- aligns the repository with the rest of the workshop: the maak release ritual, a Byggsteg pull-request gate, Guix and Nix recipes, packaging for four distributions, badges, and the documents in Org (README.org and NEWS.org). The atlas the binary writes is unchanged.
* Mon Nov 30 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.4.0
- Initial package: the atlas of a directory of projects, written as HTML,
  Markdown, Mermaid diagrams, SVG images and optional videos, from one static
  binary

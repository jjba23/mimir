;; work-atlas -- read a directory of projects and write their atlas
;;
;; SPDX-License-Identifier: MIT

(use-modules (guix packages)
             (gnu)
             (gnu packages)
             (gnu packages rust)
             (gnu packages commencement)
             (gnu packages curl)
             (gnu packages video))

(packages->manifest
 (list (list rust "out")
       (list rust "cargo")
       ;; The lints and the formatter: what `maak lint' and `maak fmt' run.
       (list rust "tools")
       ;; The standard library's sources, for the editor's language server.
       (list rust "rust-src")
       gcc-toolchain
       ;; The optional half: curl fetches Mermaid once, ffmpeg assembles the
       ;; videos, and a run with neither still writes every page.
       curl
       ffmpeg
       coreutils
       util-linux))

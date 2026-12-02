;; Mimir -- read a directory of projects and write their atlas
;;
;; SPDX-License-Identifier: MIT
;; Copyright © Josep Bigorra <jjbigorra@gmail.com>

(use-modules (guix packages)
             (guix gexp)
             (guix git-download)
             (guix import crate)
             (guix build-system cargo)
             ((guix licenses)
              #:prefix license:))

(define %source-dir
  (dirname (current-filename)))

(define-public mimir
  (package
    (name "mimir")
    (version "0.7.1")
    (source
     (local-file %source-dir
                 #:recursive? #t
                 #:select? (git-predicate %source-dir)))
    (build-system cargo-build-system)
    (arguments
     '(#:cargo-package-crates '()
       #:install-source? #f
       #:tests? #t
       #:phases
       (modify-phases %standard-phases
         (replace 'check
           (lambda* (#:key tests? #:allow-other-keys)
             (when tests?
               ;; The suite writes its atlases into temporary directories and
               ;; asks for the home directory to refuse to wipe it: a build
               ;; user without one would fail on the refusal, not on the rule.
               (setenv "HOME" (getcwd))
               (invoke "cargo" "test" "--locked"))))
         (replace 'install
           (lambda* (#:key outputs #:allow-other-keys)
             (let ((out (assoc-ref outputs "out")))
               (install-file "target/release/mimir"
                             (string-append out "/bin"))
               (install-file "README.org"
                             (string-append out "/share/doc/mimir"))
               (install-file "NEWS.org"
                             (string-append out "/share/doc/mimir"))
               (install-file "LICENSE"
                             (string-append out "/share/licenses/mimir"))))))))
    ;; Everything the crate needs is Rust: there is no C library to find, so
    ;; the recipe names no native inputs at all.
    (inputs (cargo-inputs-from-lockfile "Cargo.lock"))
    (home-page "https://github.com/jjba23/mimir")
    (synopsis "Generate architecture and domain documentation from a directory of projects")
    (description
     "Mimir reads a directory of projects and writes, as Markdown, HTML,
Mermaid diagrams, SVG images and videos, what each project is: its modules and
public API, its dependencies and their version drift, its architecture, design
patterns, external systems, domain language and relations to its neighbours.
It is one static binary: the analysis is heuristic and static, and the pages are
converted in-process rather than by a pandoc in the loop.")
    (license license:expat)))

mimir

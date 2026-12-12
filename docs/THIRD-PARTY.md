# Third-party notices

[Project licence](../LICENSE) · [Commercial licensing](../COMMERCIAL-LICENSE.md)

The project’s dual licensing applies to notepad-rs. Its dependencies retain
their own licences.

## Syntax parsing

The editor includes these MIT-licensed components for syntax checks.

- [Tree-sitter](tree-sitter-LICENSE.txt)
- [Tree-sitter Language](tree-sitter-language-LICENSE.txt)
- [Tree-sitter Java](tree-sitter-java-LICENSE.txt)

Run `notepad-rs.exe --helper parser-notices` to print the parser notices.

## Other Cargo dependencies

[Dependency notices](dependency-notices.txt) groups the locked dependencies
by licence text. The list includes build tools, such as the PNG encoder
used to package the large icon. For packages offering a choice of licences,
the file includes the MIT notice where available.

After changing the dependency set, run `cargo fetch --locked` and then
`.\scripts\update-notices.ps1` from the repository root. Review new licence
terms before committing. Run the same script with `-Check` to check the
generated file without changing it.

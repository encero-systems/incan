# Source security

Incan applies the same source-security rules in the compiler, formatter, language server and Oven.

## Bidirectional controls

The following Unicode `Bidi_Control` characters are refused when they occur literally anywhere in an Incan source file, including code, comments, strings, f-strings and docstrings (`INCAN-P0101`):

| Scalars | Names |
| --- | --- |
| U+061C | ARABIC LETTER MARK |
| U+200E, U+200F | LEFT-TO-RIGHT MARK, RIGHT-TO-LEFT MARK |
| U+202A–U+202E | LEFT-TO-RIGHT EMBEDDING, RIGHT-TO-LEFT EMBEDDING, POP DIRECTIONAL FORMATTING, LEFT-TO-RIGHT OVERRIDE, RIGHT-TO-LEFT OVERRIDE |
| U+2066–U+2069 | LEFT-TO-RIGHT ISOLATE, RIGHT-TO-LEFT ISOLATE, FIRST STRONG ISOLATE, POP DIRECTIONAL ISOLATE |

The diagnostic selects the exact control, names it and shows its visible lowercase scalar escape. In a string value, write that escape, such as `"\u{202e}"`. Outside a string, remove the control. The language server offers both edits when they apply.

Diagnostics, formatter output, hover and signature text, checked API documentation and inspection output render a control held by a decoded value as its visible scalar escape. They do not reproduce the raw control.

Diagnostics show every other control character of the source the same way: the C0 and C1 characters and DEL, such as the escape character as `\u{1b}`. A tab and a line break stay as they are. A source file therefore cannot send commands to the terminal that shows a diagnostic about it.

Oven applies the same refusal before compiling authored Rust and C-family source files in every selected local facet and dependency. Generated output directories and precompiled registry units are not authored native inputs.

## Line breaks

A line of Incan source ends with a line feed (LF) or with a carriage return and a line feed (CRLF). Both give the same program: a line break inside a triple-quoted string or an embedded fragment is one `\n` of its value either way. A UTF-8 byte-order mark at the start of a file is skipped and takes no column.

A carriage return without a line feed ends no line, although many editors show the text after it on a line of its own. In code or in a comment it is refused (`INCAN-P0103`) unless only a line break or the end of the file follows it. Save such a file with LF or CRLF line breaks.

## Confusable identifiers

Within one lexical scope, two different ASCII identifiers with the same [Unicode security skeleton](https://www.unicode.org/reports/tr39/) produce warning `INCAN-T0136`. The warning selects the later identifier and labels the earlier declaration. The skeleton maps ASCII `m` to `rn`, so `admin` and `adrnin` trigger the warning when declared in one scope.

The check is scoped: the same pair in separate functions, types, closures or comprehensions does not warn. Exact repeated spellings continue to follow the ordinary duplicate-declaration rules rather than the confusable warning.

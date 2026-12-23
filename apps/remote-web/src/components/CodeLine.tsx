//! Highlights source lines in file and diff views.
import { parse, type ParseOptions } from "sugar-high/core";
import * as ts from "sugar-high/lang/typescript";
import * as rust from "sugar-high/lang/rust";
import * as json from "sugar-high/lang/json";
import * as css from "sugar-high/lang/css";
const languages: Record<string, ParseOptions> = {
  js: ts,
  jsx: ts,
  ts,
  tsx: ts,
  rs: rust,
  json,
  css,
  scss: css,
};
const colors: Record<string, string> = {
  keyword: "text-rose-700 dark:text-rose-300",
  string: "text-violet-700 dark:text-violet-300",
  property: "text-blue-700 dark:text-blue-300",
  class: "text-sky-700 dark:text-sky-300",
  comment: "text-muted-foreground",
};
export function code(text: string, path: string) {
  const ext = path.split(".").pop()!;
  if (!Object.hasOwn(languages, ext) || text.length > 1500) return text;
  const tokens = parse(text, languages[ext]).lines[0]?.tokens;
  if (tokens?.map((t) => t.value).join("") !== text) return text;
  return tokens.map((t, i) =>
    colors[t.type] ? (
      <span className={colors[t.type]} key={i}>
        {t.value}
      </span>
    ) : (
      t.value
    ),
  );
}

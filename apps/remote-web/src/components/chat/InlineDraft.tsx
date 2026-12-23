//! Edits selectors as atomic inline widgets while retaining the exact prompt text.
import { history, historyKeymap, defaultKeymap } from "@codemirror/commands";
import { Decoration, EditorView, WidgetType, keymap } from "@codemirror/view";
import { useLayoutEffect, useRef, type RefObject } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ElementTag, elementPattern } from "./ElementTag";

class Selector extends WidgetType {
  root?: Root;
  constructor(
    readonly path: string,
    readonly from: number,
    readonly to: number,
  ) {
    super();
  }
  eq(other: Selector) {
    return other.path === this.path && other.from === this.from;
  }
  toDOM(view: EditorView) {
    const host = document.createElement("span");
    this.root = createRoot(host);
    this.root.render(
      <ElementTag
        path={this.path}
        remove={() => {
          view.dispatch({ changes: { from: this.from, to: this.to }, selection: { anchor: this.from } });
          view.focus();
        }}
      />,
    );
    return host;
  }
  destroy() {
    const root = this.root;
    queueMicrotask(() => root?.unmount());
  }
}

function tags(view: EditorView) {
  const matches = view.state.doc.toString().matchAll(elementPattern);
  return Decoration.set(
    Array.from(matches, (m) => {
      const end = m.index + m[0].length;
      return Decoration.replace({ widget: new Selector(m[1], m.index, end) }).range(m.index, end);
    }),
  );
}

export function InlineDraft({
  editor,
  caret,
  text,
  label,
  onChange,
}: {
  editor: RefObject<EditorView | null>;
  caret: RefObject<number | null>;
  text: string;
  label: string;
  onChange: (value: string) => void;
}) {
  const host = useRef<HTMLDivElement>(null);
  const change = useRef(onChange);
  change.current = onChange;
  useLayoutEffect(() => {
    const view = new EditorView({
      parent: host.current!,
      doc: text,
      selection: { anchor: caret.current ?? text.length },
      extensions: [
        EditorView.lineWrapping,
        history(),
        keymap.of([...historyKeymap, ...defaultKeymap]),
        EditorView.contentAttributes.of({ "aria-label": label }),
        EditorView.decorations.of(tags),
        EditorView.atomicRanges.of(tags),
        EditorView.updateListener.of((update) => {
          if (!update.docChanged) return;
          const value = update.state.doc.toString();
          if (value.search(elementPattern) < 0) caret.current = update.state.selection.main.head;
          change.current(value);
        }),
        EditorView.theme({
          "&.cm-focused": { outline: "none" },
          ".cm-scroller": { fontFamily: "inherit", lineHeight: "1.625", maxHeight: "210px" },
          ".cm-content": { padding: "0", minHeight: "28px", caretColor: "currentColor" },
          ".cm-line": { padding: "0" },
        }),
      ],
    });
    editor.current = view;
    caret.current = null;
    view.focus();
    return () => {
      editor.current = null;
      view.destroy();
    };
  }, [editor, caret, label]);
  useLayoutEffect(() => {
    const view = editor.current;
    if (view && view.state.doc.toString() !== text) {
      view.dispatch({
        changes: { from: 0, to: view.state.doc.length, insert: text },
        selection: { anchor: text.length },
      });
    }
  }, [text, editor]);
  return <div ref={host} className="text-[16px] text-foreground sm:text-[14.5px]" />;
}

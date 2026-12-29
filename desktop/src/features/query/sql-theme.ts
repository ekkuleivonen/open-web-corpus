import { HighlightStyle, syntaxHighlighting, syntaxTree } from "@codemirror/language";
import { Decoration, type DecorationSet, type EditorView, ViewPlugin, type ViewUpdate } from "@codemirror/view";
import { tags } from "@lezer/highlight";
import { sqlPieces } from "@/features/query/sql-pieces";

const sqlHighlight = HighlightStyle.define([
  { tag: [tags.keyword, tags.operatorKeyword, tags.modifier], color: "var(--sql-keyword)", fontWeight: "600" },
  { tag: [tags.string, tags.special(tags.string)], color: "var(--sql-string)" },
  { tag: [tags.number, tags.bool, tags.null], color: "var(--sql-number)" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], color: "var(--muted-foreground)", fontStyle: "italic" },
  { tag: [tags.typeName, tags.standard(tags.name)], color: "var(--sql-number)" },
  { tag: [tags.operator, tags.punctuation, tags.bracket, tags.separator], color: "var(--muted-foreground)" },
  { tag: [tags.name, tags.propertyName, tags.special(tags.name)], color: "var(--foreground)" },
]);

const marks = {
  called: Decoration.mark({ class: "sql-called" }),
  table: Decoration.mark({ class: "sql-table" }),
};

function decorate({ state }: EditorView): DecorationSet {
  const pieces = sqlPieces(syntaxTree(state), (from, to) => state.sliceDoc(from, to));
  return Decoration.set(pieces.map(({ from, to, kind }) => marks[kind].range(from, to)));
}

const pieces = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;
    constructor(view: EditorView) {
      this.decorations = decorate(view);
    }
    update({ docChanged, startState, state, view }: ViewUpdate) {
      if (docChanged || syntaxTree(startState) !== syntaxTree(state)) this.decorations = decorate(view);
    }
  },
  { decorations: (plugin) => plugin.decorations },
);

export const sqlHighlighting = [syntaxHighlighting(sqlHighlight), pieces];

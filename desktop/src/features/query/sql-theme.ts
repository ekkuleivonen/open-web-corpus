import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { tags } from "@lezer/highlight";

const sqlHighlight = HighlightStyle.define([
  { tag: [tags.keyword, tags.operatorKeyword, tags.modifier], color: "var(--foreground)", fontWeight: "600" },
  { tag: [tags.string, tags.special(tags.string)], color: "var(--success-foreground)" },
  { tag: [tags.number, tags.bool, tags.null], color: "var(--warning-foreground)" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], color: "var(--muted-foreground)", fontStyle: "italic" },
  { tag: [tags.typeName, tags.standard(tags.name)], color: "var(--info-foreground)" },
  { tag: [tags.operator, tags.punctuation, tags.bracket, tags.separator], color: "var(--muted-foreground)" },
  { tag: [tags.name, tags.propertyName, tags.special(tags.name)], color: "var(--foreground)" },
]);

export const sqlHighlighting = syntaxHighlighting(sqlHighlight);

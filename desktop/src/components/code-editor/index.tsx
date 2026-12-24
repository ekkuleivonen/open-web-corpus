import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { Compartment, EditorState, type Extension, Prec, Transaction } from "@codemirror/state";
import { EditorView, drawSelection, highlightActiveLine, keymap, lineNumbers, placeholder as placeholderText } from "@codemirror/view";
import { type Ref, useEffect, useEffectEvent, useImperativeHandle, useRef, useState } from "react";
import { cn } from "cn";
import { editorTheme } from "@/components/code-editor/theme";

export type CodeEditorHandle = {
  insert: (text: string) => void;
  focus: () => void;
  getSelection: () => { text: string; from: number } | null;
};

type CodeEditorProps = {
  id?: string;
  ref?: Ref<CodeEditorHandle>;
  value: string;
  onChange: (value: string) => void;
  onSubmit?: () => void;
  onSelectionChange?: (hasSelection: boolean) => void;
  label: string;
  extensions?: Extension;
  readOnly?: boolean;
  autoFocus?: boolean;
  placeholder?: string;
  className?: string;
};

const NO_EXTENSIONS: Extension = [];

function attributes(label: string, id?: string): Extension {
  const attrs: Record<string, string> = {
    "aria-label": label,
    spellcheck: "false",
    autocorrect: "off",
    autocapitalize: "off",
  };
  if (id) attrs.id = id;
  return EditorView.contentAttributes.of(attrs);
}

export function CodeEditor({
  id,
  ref,
  value,
  onChange,
  onSubmit,
  onSelectionChange,
  label,
  extensions = NO_EXTENSIONS,
  readOnly = false,
  autoFocus = false,
  placeholder,
  className,
}: CodeEditorProps) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const [slots] = useState(() => ({
    extra: new Compartment(),
    readOnly: new Compartment(),
    label: new Compartment(),
    placeholder: new Compartment(),
  }));
  const changed = useEffectEvent((text: string) => onChange(text));
  const selectionChanged = useEffectEvent((hasSelection: boolean) => onSelectionChange?.(hasSelection));
  const submit = useEffectEvent(() => {
    if (!onSubmit) return false;
    onSubmit();
    return true;
  });

  useImperativeHandle(
    ref,
    () => ({
      insert: (text) => {
        const editor = view.current;
        if (!editor) return;
        editor.dispatch(editor.state.replaceSelection(text));
        editor.focus();
      },
      focus: () => view.current?.focus(),
      getSelection: () => {
        const editor = view.current;
        if (!editor) return null;
        const { from, to } = editor.state.selection.main;
        return from === to ? null : { text: editor.state.sliceDoc(from, to), from };
      },
    }),
    [],
  );

  useEffect(() => {
    if (!host.current) return;
    const editor = new EditorView({
      parent: host.current,
      state: EditorState.create({
        doc: value,
        extensions: [
          lineNumbers(),
          highlightActiveLine(),
          drawSelection({ cursorBlinkRate: 0 }),
          history(),
          slots.extra.of(extensions),
          slots.readOnly.of(EditorState.readOnly.of(readOnly)),
          slots.label.of(attributes(label, id)),
          slots.placeholder.of(placeholder ? placeholderText(placeholder) : []),
          Prec.highest(keymap.of([{ key: "Mod-Enter", run: () => submit() }])),
          keymap.of([...defaultKeymap, ...historyKeymap, indentWithTab]),
          EditorView.updateListener.of((update) => {
            const fromOutside = update.transactions.some((transaction) => transaction.annotation(Transaction.remote));
            if (update.docChanged && !fromOutside) changed(update.state.doc.toString());
            if (update.selectionSet || update.docChanged) {
              const { from, to } = update.state.selection.main;
              selectionChanged(from !== to && update.state.sliceDoc(from, to).trim().length > 0);
            }
          }),
          editorTheme,
        ],
      }),
    });
    view.current = editor;
    if (autoFocus) {
      editor.dispatch({ selection: { anchor: editor.state.doc.length } });
      editor.focus();
    }
    return () => {
      editor.destroy();
      view.current = null;
    };
  }, []);

  useEffect(() => {
    view.current?.dispatch({ effects: slots.extra.reconfigure(extensions) });
  }, [extensions, slots]);

  useEffect(() => {
    view.current?.dispatch({ effects: slots.readOnly.reconfigure(EditorState.readOnly.of(readOnly)) });
  }, [readOnly, slots]);

  useEffect(() => {
    view.current?.dispatch({ effects: slots.label.reconfigure(attributes(label, id)) });
  }, [id, label, slots]);

  useEffect(() => {
    view.current?.dispatch({ effects: slots.placeholder.reconfigure(placeholder ? placeholderText(placeholder) : []) });
  }, [placeholder, slots]);

  useEffect(() => {
    const editor = view.current;
    if (!editor || editor.state.doc.toString() === value) return;
    editor.dispatch({
      changes: { from: 0, to: editor.state.doc.length, insert: value },
      annotations: [Transaction.remote.of(true)],
    });
  }, [value]);

  return <div ref={host} className={cn("min-h-0 overflow-hidden select-text", className)} />;
}

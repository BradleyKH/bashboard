import { autocompletion } from '@codemirror/autocomplete';
import { history, historyKeymap, indentWithTab, standardKeymap } from '@codemirror/commands';
import { MSSQL, MySQL, PostgreSQL, type SQLDialect, sql, SQLite } from '@codemirror/lang-sql';
import { syntaxHighlighting } from '@codemirror/language';
import { Annotation, Compartment, EditorState as CmState, type Extension, Prec, StateEffect, StateField } from '@codemirror/state';
import { Decoration, type DecorationSet, EditorView, keymap as cmKeymap, lineNumbers } from '@codemirror/view';
import './code/syntax.css';
import { roleHighlighter } from './code/roles';
import { codeColorsMode } from './code/schemes';
import { lookup, type Action, type Keymap } from './keymap';
import { toFontFamily } from './pane';
import { currentStatementRange, errorSpan, queryKey, runTarget, wholeTarget, type RunTarget } from './queryEditorModel';
import type { Settings } from './settings';
import type { Dialect } from './sqlDialect';
import { textFieldOwns } from './textPaneKeys';

export interface QueryEditorOptions {
  /** The text to open with. */
  text: string;
  settings: Settings;
  keymap: () => Keymap;
  dispatch: (action: Action) => boolean;
  /** A run key was pressed; `startOffset` is where `sql` starts in the editor's text. */
  onRun?: (sql: string, startOffset: number) => void;
  /** Esc while `setRunning(true)`. */
  onCancel?: () => void;
  /** The user edited the text; programmatic `setText` does not call it. */
  onChange?: (text: string) => void;
}

/** What completion offers: table names mapped to their column names. */
export interface QuerySchema {
  tables: Record<string, string[]>;
}

const CM_DIALECTS: Record<Dialect, SQLDialect> = {
  sqlite: SQLite,
  postgres: PostgreSQL,
  sqlserver: MSSQL,
  mysql: MySQL,
};

/** Marks a transaction the owner made through `setText`, which is not an edit to report. */
const programmatic = Annotation.define<boolean>();

const setError = StateEffect.define<[number, number] | null>();
const errorMark = Decoration.mark({ class: 'query-error' });

/** The underlined error span; dropped on the first edit, since its position no longer means anything. */
const errorField = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(deco, tr) {
    for (const e of tr.effects) {
      if (e.is(setError)) return e.value ? Decoration.set([errorMark.range(e.value[0], e.value[1])]) : Decoration.none;
    }
    return tr.docChanged ? Decoration.none : deco;
  },
  provide: (f) => EditorView.decorations.from(f),
});

const setDialectEffect = StateEffect.define<Dialect>();
const currentLine = Decoration.line({ class: 'query-current' });

/**
 * A line marker on the statement (the `GO` batch on SQL Server) Ctrl+Enter would run, shown only
 * with no selection and more than one statement. It tracks the dialect itself because the
 * statement splitting differs by engine.
 */
const currentStatementField = StateField.define<{ dialect: Dialect; deco: DecorationSet }>({
  create: (state) => ({ dialect: 'sqlite', deco: currentDecorations(state, 'sqlite') }),
  update(value, tr) {
    let dialect = value.dialect;
    for (const e of tr.effects) if (e.is(setDialectEffect)) dialect = e.value;
    if (!tr.docChanged && !tr.selection && dialect === value.dialect) return value;
    return { dialect, deco: currentDecorations(tr.state, dialect) };
  },
  provide: (f) => EditorView.decorations.from(f, (v) => v.deco),
});

function currentDecorations(state: CmState, dialect: Dialect): DecorationSet {
  const { from, to } = state.selection.main;
  const range = currentStatementRange(state.doc.toString(), from, to, dialect);
  if (!range) return Decoration.none;
  const first = state.doc.lineAt(range.from).number;
  const last = state.doc.lineAt(range.to).number;
  const lines = [];
  for (let n = first; n <= last; n++) lines.push(currentLine.range(state.doc.line(n).from));
  return Decoration.set(lines);
}

/** Only undo and redo: the rest of `historyKeymap` stays unbound, as in the file editor. */
const undoRedoKeys = historyKeymap.filter((b) => b.key === 'Mod-z' || b.key === 'Mod-y');

/** The look of the file editor: transparent over the backdrop, `--content-fg`, the pane's font. */
const queryTheme = EditorView.theme({
  '&': { flex: '1 1 auto', minWidth: '0', minHeight: '0', backgroundColor: 'transparent', color: 'var(--content-fg)' },
  '&.cm-focused': { outline: 'none' },
  '.cm-scroller': { fontFamily: 'inherit', lineHeight: 'normal', scrollbarGutter: 'stable' },
  '.cm-content': { padding: '4px 0', caretColor: 'var(--accent)' },
  // The selection is the browser's own (no drawSelection), so its color comes from ::selection.
  '.cm-content ::selection': { backgroundColor: 'color-mix(in srgb, var(--accent) 50%, transparent)' },
  '.cm-line': { padding: '0 8px' },
  '.cm-gutters': { backgroundColor: 'rgba(0, 0, 0, 0.25)', color: 'var(--content-faint)', border: 'none' },
  '.cm-lineNumbers .cm-gutterElement': { padding: '0 8px' },
  // Inset so the marker does not shift the text, and faint so it reads over the backdrop.
  '.query-current': {
    boxShadow: 'inset 2px 0 0 color-mix(in srgb, var(--accent) 45%, transparent)',
    backgroundColor: 'color-mix(in srgb, var(--accent) 6%, transparent)',
  },
  '.query-error': { textDecoration: 'underline wavy #e08a8a', textUnderlineOffset: '3px' },
  // The completion list, in the context menu's colors rather than CodeMirror's light default.
  '.cm-tooltip.cm-tooltip-autocomplete': {
    backgroundColor: 'rgba(6, 12, 18, 0.96)',
    color: '#d6dde2',
    border: '1px solid rgba(255, 255, 255, 0.12)',
    borderRadius: '6px',
  },
  '.cm-tooltip-autocomplete > ul > li[aria-selected]': { backgroundColor: 'rgba(255, 255, 255, 0.14)', color: 'inherit' },
  '.cm-completionMatchedText': { textDecoration: 'none', color: 'var(--accent)' },
  '.cm-completionDetail': { color: 'var(--content-faint)' },
});

/**
 * The SQL editor of the Database pane (docs/design/database.md section 4.33). Unlike `TextEditor`
 * it is not tied to a file: the pane owns the text and saves it with the workspace.
 */
export class QueryEditor {
  readonly el: HTMLElement;
  private readonly view: EditorView;
  private readonly opts: QueryEditorOptions;
  private readonly highlightConf = new Compartment();
  private readonly sqlConf = new Compartment();
  private dialect: Dialect = 'sqlite';
  private schema: QuerySchema = { tables: {} };
  private running = false;
  private disposed = false;

  constructor(opts: QueryEditorOptions) {
    this.opts = opts;
    this.el = document.createElement('div');
    this.el.className = 'query-editor';
    this.el.style.cssText = 'display:flex;flex-direction:column;flex:1 1 auto;min-width:0;min-height:0';

    const extensions: Extension[] = [
      // Runs before CodeMirror's keymap, so run keys and app chords win over its bindings.
      Prec.highest(EditorView.domEventHandlers({ keydown: (e) => this.onKeyDown(e) })),
      history(),
      cmKeymap.of([indentWithTab, ...standardKeymap, ...undoRedoKeys]),
      CmState.tabSize.of(4),
      this.sqlConf.of(this.sqlExtension()),
      // The SQL language only supplies completion sources; this shows them, with the schema tree's
      // loaded tables and columns from setSchema.
      autocompletion(),
      this.highlightConf.of([]),
      lineNumbers(),
      errorField,
      currentStatementField,
      queryTheme,
      EditorView.contentAttributes.of({ spellcheck: 'false' }),
      EditorView.updateListener.of((u) => {
        if (u.docChanged && !u.transactions.some((tr) => tr.annotation(programmatic))) {
          this.opts.onChange?.(u.state.doc.toString());
        }
      }),
    ];
    this.view = new EditorView({ parent: this.el, state: CmState.create({ doc: opts.text, extensions }) });
    this.applySettings(opts.settings);
  }

  getText(): string {
    return this.view.state.doc.toString();
  }

  /** Replaces the whole text without calling `onChange`, and clears any error mark. */
  setText(text: string): void {
    this.view.dispatch({
      changes: { from: 0, to: this.view.state.doc.length, insert: text },
      annotations: programmatic.of(true),
    });
  }

  /**
   * Replaces `range` (the selection when omitted) with `text` as an edit the user could have
   * made: undoable and reported through `onChange`, so it saves. Selects the inserted text when
   * `select`, else puts the cursor after it.
   */
  insert(text: string, range?: { from: number; to: number }, select = false): void {
    const sel = this.view.state.selection.main;
    const from = range?.from ?? sel.from;
    const to = range?.to ?? sel.to;
    const end = from + text.length;
    this.view.dispatch({
      changes: { from, to, insert: text },
      selection: select ? { anchor: from, head: end } : { anchor: end },
      scrollIntoView: true,
    });
  }

  /**
   * Switches the language to the connection's engine: its quoting and keywords for highlighting
   * and completion, and its statement splitting for run-at-cursor (the `GO` batch on SQL Server).
   */
  setDialect(dialect: Dialect): void {
    if (dialect === this.dialect) return;
    this.dialect = dialect;
    this.view.dispatch({ effects: setDialectEffect.of(dialect) });
    this.reconfigureSql();
  }

  /** Sets the tables and columns completion offers; an empty `tables` clears them. */
  setSchema(schema: QuerySchema): void {
    this.schema = schema;
    this.reconfigureSql();
  }

  focus(): void {
    this.view.focus();
  }

  /** Whether a run is in flight: Esc cancels while it is, and the run keys do nothing. */
  setRunning(running: boolean): void {
    this.running = running;
  }

  /**
   * Underlines the error at `offset`, which is relative to the submitted text that began at
   * `startOffset`. Both are UTF-16 units, the same as the editor's own indices. The mark goes
   * at the first edit.
   */
  markError(offset: number, startOffset = 0): void {
    const span = errorSpan(this.getText(), startOffset + offset);
    if (!span) return;
    this.view.dispatch({
      effects: [setError.of(span), EditorView.scrollIntoView(span[0], { y: 'nearest', yMargin: 20 })],
    });
  }

  clearError(): void {
    this.view.dispatch({ effects: setError.of(null) });
  }

  applySettings(settings: Settings): void {
    this.el.style.fontFamily = toFontFamily(settings.font.family);
    this.el.style.fontSize = `${settings.font.size}px`;
    this.view.requestMeasure();
    const colored = codeColorsMode(settings.codeColors.scheme) !== 'plain';
    this.view.dispatch({ effects: this.highlightConf.reconfigure(colored ? syntaxHighlighting(roleHighlighter) : []) });
  }

  private sqlExtension(): Extension {
    // Keywords stay upper case on SQL Server only, where that is the convention for T-SQL.
    return sql({
      dialect: CM_DIALECTS[this.dialect],
      schema: this.schema.tables,
      upperCaseKeywords: this.dialect === 'sqlserver',
    });
  }

  private reconfigureSql(): void {
    this.view.dispatch({ effects: this.sqlConf.reconfigure(this.sqlExtension()) });
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.view.destroy();
    this.el.remove();
  }

  /** True when the key was handled here, which keeps it from CodeMirror's keymap. */
  private onKeyDown(e: KeyboardEvent): boolean {
    const key = queryKey(e);
    if (key === 'cancel') {
      // Esc with nothing running stays CodeMirror's (it leaves tab focus mode).
      if (!this.running) return false;
      return this.consume(e, () => this.opts.onCancel?.());
    }
    if (key) {
      return this.consume(e, () => {
        if (this.running) return;
        const target = this.target(key === 'runAll');
        if (target) this.opts.onRun?.(target.sql, target.start);
      });
    }
    const action = lookup(this.opts.keymap(), e);
    if (action && !textFieldOwns(action) && this.opts.dispatch(action)) {
      e.preventDefault();
      e.stopPropagation();
      return true;
    }
    return false;
  }

  private consume(e: KeyboardEvent, run: () => void): boolean {
    e.preventDefault();
    e.stopPropagation();
    run();
    return true;
  }

  private target(whole: boolean): RunTarget | null {
    const text = this.getText();
    if (whole) return wholeTarget(text);
    const { from, to } = this.view.state.selection.main;
    return runTarget(text, from, to, this.dialect);
  }
}

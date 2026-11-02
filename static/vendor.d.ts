/** Types for vendored browser libraries loaded from /static. */

declare module "/static/codejar@5.0.0*" {
  export type Position = {
    start: number;
    end: number;
    dir?: "->" | "<-";
  };

  export type Options = {
    tab: string;
    indentOn: RegExp;
    moveToNewLine: RegExp;
    spellcheck: boolean;
    catchTab: boolean;
    preserveIdent: boolean;
    addClosing: boolean;
    history: boolean;
    window: Window & typeof globalThis;
    autoclose: { open: string; close: string };
  };

  export type Highlighter = (editor: HTMLElement, pos?: Position) => void;

  export type CodeJarInstance = {
    updateOptions(options: Partial<Options>): void;
    updateCode(code: string, callOnUpdate?: boolean): void;
    onUpdate(callback: (code: string) => void): void;
    toString(): string;
    save(): Position;
    restore(pos: Position): void;
    recordHistory(): void;
    destroy(): void;
  };

  export function CodeJar(
    editor: HTMLElement,
    highlight: Highlighter,
    options?: Partial<Options>,
  ): CodeJarInstance;
}

declare module "/static/prism-*" {}

type PrismGrammar = Record<string, unknown>;

interface PrismStatic {
  languages: Record<string, PrismGrammar | undefined>;
  highlight(text: string, grammar: PrismGrammar, language: string): string;
}

interface Window {
  Prism?: PrismStatic;
}

declare var Prism: PrismStatic;

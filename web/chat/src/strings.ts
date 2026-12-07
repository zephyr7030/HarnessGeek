export interface ChatStrings {
  automation: string;
  awaiting: string;
  arguments: string;
  result: string;
  commandOutput: string;
  screenshot: string;
  imageExpired: string;
  imageUnavailable: string;
  fileChanges: string;
  showAll: string;
  cancelCommand: string;
  askOther: string;
  askCancelled: string;
  askChosen: string;
  compacted: string;
  incomplete: string;
  replyCut: string;
  interrupted: string;
  failed: (detail: string) => string;
  errorDetails: string;
  retry: string;
  thinking: string;
  thought: string;
  thoughtFor: (seconds: number) => string;
  foldedSteps: (count: number) => string;
  copy: string;
  copied: string;
  editAndResend: string;
  regenerate: string;
  exportMarkdown: string;
  loadOlder: string;
  latestMessage: string;
  renderError: string;
  reload: string;
  sending: string;
  queued: string;
  runningTool: (tool: string) => string;
  toolOk: string;
  toolFailed: string;
  toolCancelled: string;
  toolRunning: string;
  waitingModel: string;
  retrying: (cause: string, seconds: number, attempt: number) => string;
  causeText: (cause: string | null | undefined) => string;
}

/**
 * The page's wording as the App sends it in the style message: strings.xml is the only source
 * (architecture.md §6.1). `text` holds plain strings and Android templates (`%1$s`, `%d`),
 * `plurals` one form per plural category, `causes` the meaning of each failure cause.
 */
export interface StringsPayload {
  text: Record<string, string>;
  plurals: Record<string, Record<string, string>>;
  causes: Record<string, string>;
}

/** Every key of `text`; the App's PAGE_TEXTS must name the same ones (PageStringsTest). */
export const TEXT_KEYS = [
  "automation",
  "awaiting",
  "arguments",
  "result",
  "commandOutput",
  "screenshot",
  "imageExpired",
  "imageUnavailable",
  "fileChanges",
  "showAll",
  "cancelCommand",
  "askOther",
  "askCancelled",
  "askChosen",
  "compacted",
  "incomplete",
  "replyCut",
  "interrupted",
  "failed",
  "errorDetails",
  "retry",
  "thinking",
  "thought",
  "thoughtFor",
  "copy",
  "copied",
  "editAndResend",
  "regenerate",
  "exportMarkdown",
  "loadOlder",
  "latestMessage",
  "renderError",
  "reload",
  "sending",
  "queued",
  "runningTool",
  "toolOk",
  "toolFailed",
  "toolCancelled",
  "toolRunning",
  "waitingModel",
  "retrying",
] as const;

/** Fills an Android template: `%1$s` by position, a bare `%s` or `%d` in order. */
export function formatTemplate(template: string, ...args: Array<string | number>): string {
  let next = 0;
  return template.replace(/%(?:(\d+)\$)?[sd]/g, (_match, index: string | undefined) =>
    String(args[index ? Number(index) - 1 : next++] ?? ""),
  );
}

export function chatStrings(payload: StringsPayload | undefined, locale: string | undefined): ChatStrings {
  const text = (key: (typeof TEXT_KEYS)[number]) => payload?.text[key] ?? "";
  const rules = new Intl.PluralRules(locale);
  const plural = (key: string, count: number) => {
    const forms = payload?.plurals[key] ?? {};
    return formatTemplate(forms[rules.select(count)] ?? forms.other ?? "", count);
  };
  return {
    automation: text("automation"),
    awaiting: text("awaiting"),
    arguments: text("arguments"),
    result: text("result"),
    commandOutput: text("commandOutput"),
    screenshot: text("screenshot"),
    imageExpired: text("imageExpired"),
    imageUnavailable: text("imageUnavailable"),
    fileChanges: text("fileChanges"),
    showAll: text("showAll"),
    cancelCommand: text("cancelCommand"),
    askOther: text("askOther"),
    askCancelled: text("askCancelled"),
    askChosen: text("askChosen"),
    compacted: text("compacted"),
    incomplete: text("incomplete"),
    replyCut: text("replyCut"),
    interrupted: text("interrupted"),
    errorDetails: text("errorDetails"),
    retry: text("retry"),
    thinking: text("thinking"),
    thought: text("thought"),
    copy: text("copy"),
    copied: text("copied"),
    editAndResend: text("editAndResend"),
    regenerate: text("regenerate"),
    exportMarkdown: text("exportMarkdown"),
    loadOlder: text("loadOlder"),
    latestMessage: text("latestMessage"),
    renderError: text("renderError"),
    reload: text("reload"),
    sending: text("sending"),
    queued: text("queued"),
    toolOk: text("toolOk"),
    toolFailed: text("toolFailed"),
    toolCancelled: text("toolCancelled"),
    toolRunning: text("toolRunning"),
    waitingModel: text("waitingModel"),
    failed: (detail) => formatTemplate(text("failed"), detail),
    thoughtFor: (seconds) => formatTemplate(text("thoughtFor"), seconds),
    foldedSteps: (count) => plural("foldedSteps", count),
    runningTool: (tool) => formatTemplate(text("runningTool"), tool),
    retrying: (cause, seconds, attempt) => formatTemplate(text("retrying"), cause, seconds, attempt),
    causeText: (cause) => (cause ? payload?.causes[cause] : undefined) ?? payload?.causes.unknown ?? "",
  };
}

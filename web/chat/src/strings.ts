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

const EN_CAUSES: Record<string, string> = {
  rate_limit: "The provider is limiting the request rate",
  quota: "The account\u2019s quota or balance is used up: switch models or top up",
  auth: "The API key is invalid or not allowed: check the provider in settings",
  content_filter: "The provider\u2019s content filter blocked the request",
  model_not_found: "The provider does not know this model: check its name",
  context_overflow: "The conversation is longer than the model\u2019s context, even after a summary",
  invalid_request: "The provider refused the request",
  overloaded: "The provider failed or is overloaded",
  network: "The connection failed",
  unreachable: "No network: the provider cannot be reached",
  timeout: "The provider took too long to answer",
  stream: "The reply broke off midway",
  bad_output: "The provider sent something unreadable",
};

const ZH_CAUSES: Record<string, string> = {
  rate_limit: "服务商限流了",
  quota: "账户额度或余额已用完，请换个模型或充值",
  auth: "API 密钥无效或没有权限，请到设置里检查服务商",
  content_filter: "请求被服务商的内容审核拦截",
  model_not_found: "服务商没有这个模型，请检查模型名称",
  context_overflow: "对话超出模型的上下文长度，摘要后仍放不下",
  invalid_request: "服务商拒绝了这个请求",
  overloaded: "服务商出错或过载",
  network: "网络连接失败",
  unreachable: "没有网络，连不上服务商",
  timeout: "服务商响应超时",
  stream: "回复中途断开",
  bad_output: "服务商返回了无法识别的内容",
};

const EN_STRINGS: ChatStrings = {
  automation: "Automation",
  awaiting: "Waiting for a reply",
  arguments: "Arguments",
  result: "Result",
  commandOutput: "Command output",
  screenshot: "Screenshot",
  imageExpired: "Image expired or cleared",
  imageUnavailable: "Image unavailable",
  fileChanges: "Changes",
  showAll: "Show all",
  cancelCommand: "Cancel command",
  askOther: "Other\u2026",
  askCancelled: "Not answered: the turn was stopped",
  askChosen: "Chosen",
  compacted: "Everything above is compacted",
  incomplete: "Reply cut off",
  replyCut: "The reply reached the maximum output length and was cut off",
  interrupted: "Interrupted",
  failed: (detail) => `Failed: ${detail}`,
  errorDetails: "Details",
  retry: "Retry",
  thinking: "Thinking\u2026",
  thought: "Thought",
  thoughtFor: (seconds) => `Thought for ${seconds} s`,
  foldedSteps: (count) => (count === 1 ? "1 step completed" : `${count} steps completed`),
  copy: "Copy",
  copied: "Copied",
  editAndResend: "Edit and resend",
  regenerate: "Regenerate",
  exportMarkdown: "Export as Markdown",
  loadOlder: "Load older",
  latestMessage: "Latest message",
  renderError: "Chat view failed to render",
  reload: "Reload",
  sending: "Sending\u2026",
  queued: "Queued",
  runningTool: (tool) => `Running \u00b7 ${tool}`,
  toolOk: "Done",
  toolFailed: "Failed",
  toolCancelled: "Cancelled",
  toolRunning: "Running",
  waitingModel: "Waiting for the model\u2026",
  retrying: (cause, seconds, attempt) => `${cause}, retrying in ${seconds}s (attempt ${attempt})`,
  causeText: (cause) => (cause && EN_CAUSES[cause]) || "The model request failed",
};

const ZH_STRINGS: ChatStrings = {
  automation: "自动化",
  awaiting: "待响应",
  arguments: "参数",
  result: "结果",
  commandOutput: "命令输出",
  screenshot: "截图",
  imageExpired: "图片已过期或已清理",
  imageUnavailable: "无法加载图片",
  fileChanges: "文件改动",
  showAll: "显示全部",
  cancelCommand: "取消命令",
  askOther: "其他…",
  askCancelled: "未回答：本轮已停止",
  askChosen: "已选",
  compacted: "以上内容已压缩",
  incomplete: "回复未完成",
  replyCut: "回复达到最大输出长度，后面的内容被截断",
  interrupted: "已中断",
  failed: (detail) => `出错：${detail}`,
  errorDetails: "详情",
  retry: "重试",
  thinking: "思考中…",
  thought: "已思考",
  thoughtFor: (seconds) => `已思考 ${seconds} 秒`,
  foldedSteps: (count) => `已完成 ${count} 项`,
  copy: "复制",
  copied: "已复制",
  editAndResend: "编辑后重发",
  regenerate: "重新生成",
  exportMarkdown: "导出为 Markdown",
  loadOlder: "加载更早记录",
  latestMessage: "最新消息",
  renderError: "对话视图渲染失败",
  reload: "重载",
  sending: "发送中…",
  queued: "排队中",
  runningTool: (tool) => `正在运行 · ${tool}`,
  toolOk: "已完成",
  toolFailed: "失败",
  toolCancelled: "已取消",
  toolRunning: "运行中",
  waitingModel: "等待模型回复…",
  retrying: (cause, seconds, attempt) => `${cause}，${seconds} 秒后重试（第 ${attempt} 次）`,
  causeText: (cause) => (cause && ZH_CAUSES[cause]) || "模型请求失败",
};

export function getChatStrings(locale: string | undefined): ChatStrings {
  return locale?.toLowerCase().startsWith("zh") ? ZH_STRINGS : EN_STRINGS;
}

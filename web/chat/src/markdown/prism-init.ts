// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
import Prism from "prismjs";

// Ensure Prism language components loaded asynchronously register onto globalThis.Prism.
(globalThis as { Prism?: typeof Prism }).Prism = Prism;

export default Prism;

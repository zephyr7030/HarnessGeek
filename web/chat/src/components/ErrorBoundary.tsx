import { Component, type ErrorInfo, type ReactNode } from "react";

interface ErrorBoundaryState {
  message: string | null;
}

export class ChatErrorBoundary extends Component<
  { children: ReactNode },
  ErrorBoundaryState
> {
  override state: ErrorBoundaryState = { message: null };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { message: error.message || "Render error" };
  }

  override componentDidCatch(_error: Error, _info: ErrorInfo): void {
    // Error is rendered to the user via the explicit reload banner below.
  }

  override render(): ReactNode {
    if (this.state.message !== null) {
      const zh =
        typeof navigator !== "undefined" && navigator.language.toLowerCase().startsWith("zh");
      return (
        <div className="error-banner" role="alert">
          <span className="error-banner-text">
            {zh ? "对话视图渲染失败：" : "Chat view failed to render: "}
            {this.state.message}
          </span>
          <button
            type="button"
            className="text-btn"
            onClick={() => window.location.reload()}
          >
            {zh ? "重载" : "Reload"}
          </button>
        </div>
      );
    }
    return this.props.children;
  }
}

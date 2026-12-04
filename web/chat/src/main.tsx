import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App.tsx";
import { ChatErrorBoundary } from "./components/ErrorBoundary.tsx";
import "./styles.css";

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <ChatErrorBoundary>
        <App />
      </ChatErrorBoundary>
    </StrictMode>,
  );
}

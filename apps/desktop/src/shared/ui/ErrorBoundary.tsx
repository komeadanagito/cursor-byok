//! Catches render-time errors inside routes so one broken view cannot blank the whole window.
import { Component, type ErrorInfo, type ReactNode } from "react";
import { Button } from "./Button";
import { Card } from "./Card";

type ErrorBoundaryProps = {
  children: ReactNode;
  resetKey?: string;
};

type ErrorBoundaryState = {
  error: Error | null;
};

export class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  state: ErrorBoundaryState = { error: null };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error };
  }

  componentDidUpdate(previousProps: ErrorBoundaryProps) {
    if (this.state.error && previousProps.resetKey !== this.props.resetKey) {
      this.setState({ error: null });
    }
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error("UI render error:", error, info.componentStack);
  }

  private retry = () => {
    this.setState({ error: null });
  };

  render() {
    if (!this.state.error) return this.props.children;
    return (
      <div style={{ padding: 20 }}>
        <Card style={{ padding: 20, display: "flex", flexDirection: "column", gap: 12 }}>
          <strong>{t("页面渲染出现异常")}</strong>
          <div style={{ fontSize: 12, color: "var(--vscode-descriptionForeground)", wordBreak: "break-word" }}>
            {this.state.error.message || t("未知错误")}
          </div>
          <div>
            <Button size="small" variant="primary" onClick={this.retry}>
              {t("重试")}
            </Button>
          </div>
        </Card>
      </div>
    );
  }
}

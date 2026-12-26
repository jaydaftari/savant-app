"use client";

/** Keeps a page working when the 3D stage can't start: the stage disappears and the 2D poster underneath stays. */
import { Component, type ReactNode } from "react";

export class StageBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidCatch(error: unknown) {
    console.warn("[one-screen] 3D stage disabled", error);
  }

  render() {
    // The poster underneath stays in view.
    return this.state.failed ? null : this.props.children;
  }
}

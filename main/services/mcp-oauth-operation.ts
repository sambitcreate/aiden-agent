export interface McpOAuthGeneration {
  readonly serverId: string;
  readonly generation: number;
}

export interface McpOAuthOperation extends McpOAuthGeneration {
  readonly signal: AbortSignal;
}

/** Sign-in stopped; callers report it quietly, not as a failure. */
export class McpOAuthCancelledError extends Error {
  readonly code = "mcp-oauth-cancelled";
  /** True when another concurrent sign-in for the same server committed first. */
  readonly completedElsewhere: boolean;
  constructor(options: { completedElsewhere?: boolean } = {}) {
    const completedElsewhere = options.completedElsewhere === true;
    super(completedElsewhere ? "Sign-in completed in another window." : "Sign-in was cancelled.");
    this.name = "McpOAuthCancelledError";
    this.completedElsewhere = completedElsewhere;
  }
}

interface ActiveOperation {
  readonly operation: McpOAuthOperation;
  readonly controller: AbortController;
}

/** Owns OAuth generations so cleanup can permanently supersede stale writers. */
export class McpOAuthOperationGate {
  private readonly interactive = new Map<string, Set<ActiveOperation>>();
  private readonly generations = new Map<string, number>();
  private readonly suspended = new Map<string, number>();

  snapshot(serverId: string): McpOAuthGeneration {
    return { serverId, generation: this.generations.get(serverId) ?? 0 };
  }

  begin(serverId: string): McpOAuthOperation {
    if ((this.suspended.get(serverId) ?? 0) > 0) {
      throw new Error("MCP credentials are being updated. Try again in a moment.");
    }
    let active = this.interactive.get(serverId);
    let generation = this.generations.get(serverId) ?? 0;
    if (!active || active.size === 0) {
      generation += 1;
      this.generations.set(serverId, generation);
      active = new Set();
      this.interactive.set(serverId, active);
    }
    const controller = new AbortController();
    const operation: McpOAuthOperation = { serverId, generation, signal: controller.signal };
    active.add({ operation, controller });
    return operation;
  }

  invalidate(serverId: string): void {
    const active = this.interactive.get(serverId);
    this.interactive.delete(serverId);
    this.generations.set(serverId, (this.generations.get(serverId) ?? 0) + 1);
    if (active) {
      for (const entry of active) {
        entry.controller.abort(new Error("MCP authorization was superseded by a config change."));
      }
    }
  }

  /**
   * The user stopped an interactive sign-in. Aborts every active attempt for
   * this server with a cancellation reason and supersedes its generation;
   * false when nothing was waiting.
   */
  cancel(serverId: string): boolean {
    const active = this.interactive.get(serverId);
    if (!active || active.size === 0) return false;
    this.interactive.delete(serverId);
    this.generations.set(serverId, (this.generations.get(serverId) ?? 0) + 1);
    for (const entry of active) {
      entry.controller.abort(new McpOAuthCancelledError());
    }
    return true;
  }

  /**
   * Claim the commit slot for `operation` and abort all sibling interactive
   * attempts for the same server so a racing sibling cannot overwrite the
   * committed session. Siblings abort with a cancellation marked
   * `completedElsewhere`. Returns false when `operation` is no longer current.
   */
  claimCommit(operation: McpOAuthOperation): boolean {
    if (!this.isCurrent(operation)) return false;
    const active = this.interactive.get(operation.serverId);
    if (!active) return false;
    const siblings: ActiveOperation[] = [];
    for (const entry of active) {
      if (entry.operation !== operation) {
        siblings.push(entry);
      }
    }
    for (const sibling of siblings) {
      active.delete(sibling);
    }
    for (const sibling of siblings) {
      sibling.controller.abort(new McpOAuthCancelledError({ completedElsewhere: true }));
    }
    return true;
  }

  suspend(serverId: string): () => void {
    this.invalidate(serverId);
    this.suspended.set(serverId, (this.suspended.get(serverId) ?? 0) + 1);
    let active = true;
    return () => {
      if (!active) return;
      active = false;
      this.invalidate(serverId);
      const remaining = (this.suspended.get(serverId) ?? 1) - 1;
      if (remaining > 0) this.suspended.set(serverId, remaining);
      else this.suspended.delete(serverId);
    };
  }

  end(operation: McpOAuthOperation): void {
    const active = this.interactive.get(operation.serverId);
    if (!active) return;
    for (const entry of active) {
      if (entry.operation === operation) {
        active.delete(entry);
        break;
      }
    }
    if (active.size === 0) {
      this.interactive.delete(operation.serverId);
    }
  }

  isCurrent(operation: McpOAuthGeneration): boolean {
    if ((this.suspended.get(operation.serverId) ?? 0) > 0) return false;
    if ((this.generations.get(operation.serverId) ?? 0) !== operation.generation) return false;
    const active = this.interactive.get(operation.serverId);
    if ("signal" in operation) {
      const interactive = operation as McpOAuthOperation;
      if (interactive.signal.aborted || !active) return false;
      for (const entry of active) {
        if (entry.operation === interactive) return true;
      }
      return false;
    }
    return !active || active.size === 0;
  }

  canMutate(serverId: string, operation: McpOAuthGeneration): boolean {
    return operation.serverId === serverId && this.isCurrent(operation);
  }

  assertMutationAllowed(serverId: string, operation: McpOAuthGeneration): void {
    if (!this.canMutate(serverId, operation)) {
      throw new Error("MCP authorization is in progress. Try the request again after sign-in.");
    }
  }
}

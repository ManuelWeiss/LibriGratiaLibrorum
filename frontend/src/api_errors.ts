// Client-side error types. Thrown by the client, rendered by views.

import { isNumber, isRecord, isString } from "./api_primitives.js";

export class UnauthorizedError extends Error {
  override readonly name = "UnauthorizedError";
  constructor() {
    super("authentication required");
  }
}

export class ApiProblemError extends Error {
  override readonly name = "ApiProblemError";
  constructor(
    readonly status: number,
    readonly title: string,
    readonly detail: string,
  ) {
    super(detail || title);
  }
}

export class ApiShapeError extends Error {
  override readonly name = "ApiShapeError";
  constructor(path: string) {
    super(`unexpected server response (at ${path})`);
  }
}

/**
 * The in-flight upload was aborted by the caller (Cancel button,
 * dialog close, or navigation teardown). Distinct from a failure:
 * the server never saw (or never finished seeing) this file, so
 * the upload view reports "cancelled", not "failed", and the
 * queue stops instead of continuing.
 */
export class UploadCancelledError extends Error {
  override readonly name = "UploadCancelledError";
  constructor() {
    super("upload cancelled");
  }
}

export interface ProblemDetails {
  type: string;
  title: string;
  status: number;
  detail: string;
  instance?: string;
}

export function isProblemDetails(value: unknown): value is ProblemDetails {
  return (
    isRecord(value) &&
    isString(value["type"]) &&
    isString(value["title"]) &&
    isNumber(value["status"]) &&
    isString(value["detail"])
  );
}

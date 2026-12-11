// Primitive runtime type checks shared by the trust-boundary guards.

export type UnknownRecord = Record<string, unknown>;

export function isRecord(value: unknown): value is UnknownRecord {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function isString(value: unknown): value is string {
  return typeof value === "string";
}

export function isNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

export function isNullableString(value: unknown): value is string | null {
  return value === null || isString(value);
}

export function isNullableNumber(value: unknown): value is number | null {
  return value === null || isNumber(value);
}

export function isBoolean(value: unknown): value is boolean {
  return typeof value === "boolean";
}

export function isBookFileDto(value: unknown): boolean {
  return (
    isRecord(value) &&
    isNumber(value["id"]) &&
    isString(value["filename"]) &&
    isString(value["format"]) &&
    isNumber(value["size"])
  );
}

export function isFacetCountDto(value: unknown): boolean {
  return (
    isRecord(value) && isString(value["name"]) && isNumber(value["count"])
  );
}

// Provider match: the "Match metadata" panel on book detail.
// The candidates GET is stubbed at the browser network layer for
// deterministic, offline-safe fixtures; the Apply PATCH still
// hits the real server. Why not a server-side mirror: the only
// origin override (`AppState.test_provider_base`) is `#[cfg(test)]`,
// so the built server binary the e2e harness boots cannot be
// pointed at a local mirror. The server-side provider legs are
// proven Rust-side instead (`contract_provider_tests` against a
// local mirror); a live-Open Library e2e would be flaky-by-nature
// (egress / rate limits, and the seeded titles match nothing).

import type { Page } from "@playwright/test";
import { expect, test } from "@playwright/test";

import { PROVIDER_TARGET_TITLE, loginAsAlice, searchLibrary } from "./helpers.js";

const CANDIDATES_URL = "**/provider-candidates*";

const CANDIDATE_ONE = "Provider Target E2E Remixed";
const CANDIDATE_TWO = "Provider Target E2E Alternate";
const SECOND_AUTHORS = "E2E Provider Author, Second Author";

const CANDIDATES_FIXTURE = {
  candidates: [
    {
      ol_key: "/works/OL-provider-1",
      title: CANDIDATE_ONE,
      authors: ["Remix Author"],
      first_publish_year: 2008,
      isbn: "9780132350884",
      cover_id: 8065615,
    },
    {
      ol_key: "/works/OL-provider-2",
      title: CANDIDATE_TWO,
      authors: ["E2E Provider Author", "Second Author"],
      first_publish_year: 1999,
      isbn: null,
      cover_id: null,
    },
  ],
};

async function openProviderDetail(page: Page): Promise<void> {
  await loginAsAlice(page);
  await searchLibrary(page, PROVIDER_TARGET_TITLE);
  await expect(page.getByRole("link", { name: PROVIDER_TARGET_TITLE })).toBeVisible();
  await page.getByRole("link", { name: PROVIDER_TARGET_TITLE }).click();
  await expect(page.getByRole("button", { name: "Match metadata", exact: true })).toBeVisible();
}

test("match panel applies picked fields (first checked suggestion wins per field)", async ({ page }) => {
  await page.route(CANDIDATES_URL, (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(CANDIDATES_FIXTURE) }),
  );
  await openProviderDetail(page);

  await page.getByRole("button", { name: "Match metadata", exact: true }).click();
  await expect(page.getByLabel(`Use title from "${CANDIDATE_ONE}"`)).toBeVisible();
  await expect(page.getByLabel(`Use title from "${CANDIDATE_TWO}"`)).toBeVisible();
  await expect(page.getByText("ISBN 9780132350884 (reference only).")).toBeVisible();

  // Title + year from the first suggestion, authors from the second
  // (title checked on both — the first one wins).
  await page.getByLabel(`Use title from "${CANDIDATE_ONE}"`).check();
  await page.getByLabel(`Use title from "${CANDIDATE_TWO}"`).check();
  await page.getByLabel(`Use authors from "${CANDIDATE_TWO}"`).check();
  await page.getByLabel(`Use year from "${CANDIDATE_ONE}"`).check();

  await page.getByRole("button", { name: "Apply", exact: true }).click();
  await expect(page.getByText("Metadata updated from Open Library.")).toBeVisible();
  await expect(page.getByRole("heading", { name: CANDIDATE_ONE })).toBeVisible();
  await expect(page.getByRole("link", { name: SECOND_AUTHORS })).toBeVisible();
  await expect(page.locator(".meta-list dd", { hasText: "2008" })).toBeVisible();
});

test("match panel retries the fetch after provider_unavailable", async ({ page }) => {
  let calls = 0;
  await page.route(CANDIDATES_URL, async (route) => {
    calls += 1;
    if (calls === 1) {
      await route.fulfill({
        status: 502,
        contentType: "application/problem+json",
        body: JSON.stringify({
          type: "https://lgl.example/problems/provider_unavailable",
          title: "provider_unavailable",
          status: 502,
          detail: "provider request failed",
        }),
      });
      return;
    }
    await route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify({ candidates: [CANDIDATES_FIXTURE.candidates[0]] }),
    });
  });
  await openProviderDetail(page);

  await page.getByRole("button", { name: "Match metadata", exact: true }).click();
  await expect(page.getByText("provider request failed")).toBeVisible();
  await page.getByRole("button", { name: "Retry", exact: true }).click();
  await expect(page.getByLabel(`Use title from "${CANDIDATE_ONE}"`)).toBeVisible();
});

test("match panel shows the empty-list copy", async ({ page }) => {
  await page.route(CANDIDATES_URL, (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ candidates: [] }) }),
  );
  await openProviderDetail(page);

  await page.getByRole("button", { name: "Match metadata", exact: true }).click();
  await expect(page.getByText("No candidates from this provider.")).toBeVisible();
});

test("match panel keeps picks when apply fails, then succeeds", async ({ page }) => {
  let failPatch = true;
  await page.route(CANDIDATES_URL, (route) =>
    route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(CANDIDATES_FIXTURE) }),
  );
  // `*` does not cross path segments, so this pattern matches only
  // the single-segment book URL (detail GET + PATCH), never the
  // two-segment candidates URL above — the two routes cannot clash.
  await page.route("**/api/v1/books/*", async (route) => {
    if (route.request().method() === "PATCH" && failPatch) {
      await route.fulfill({
        status: 400,
        contentType: "application/problem+json",
        body: JSON.stringify({
          type: "https://lgl.example/problems/invalid_input",
          title: "invalid_input",
          status: 400,
          detail: "invalid metadata",
        }),
      });
      return;
    }
    await route.continue();
  });
  await openProviderDetail(page);

  await page.getByRole("button", { name: "Match metadata", exact: true }).click();
  const titleBox = page.getByLabel(`Use title from "${CANDIDATE_ONE}"`);
  await expect(titleBox).toBeVisible();
  await titleBox.check();

  await page.getByRole("button", { name: "Apply", exact: true }).click();
  await expect(page.getByText("invalid metadata")).toBeVisible();
  // Panel stays open with the pick kept.
  await expect(page.getByLabel(`Use title from "${CANDIDATE_ONE}"`)).toBeChecked();

  failPatch = false;
  await page.getByRole("button", { name: "Apply", exact: true }).click();
  await expect(page.getByText("Metadata updated from Open Library.")).toBeVisible();
  await expect(page.getByRole("heading", { name: CANDIDATE_ONE })).toBeVisible();
});

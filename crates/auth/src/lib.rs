//! Auth types (Phase 2 owns users/sessions/tokens). Phase 0: policy surface.
//!
//! Authorization is file-level: a book is visible iff >= 1 of its files sits
//! in a collection the actor may read. Every surface (list, search, facets,
//! covers, downloads, OPDS, SSE, bulk, jobs) enforces the same rule in SQL.

use libris_core::{AccessLevel, ExecutionContext};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionGrant {
    pub collection_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub level: AccessLevel,
    pub granted_by: uuid::Uuid,
}

/// Policy port the service layer (and later the HTTP layer) must consult.
/// Phase 2 implements it against `collection_access`; Phase 0 pins the shape.
pub trait AuthorizationService: Send + Sync {
    fn can_read_collection(&self, ctx: &ExecutionContext, collection: uuid::Uuid) -> bool;
    fn can_write_collection(&self, ctx: &ExecutionContext, collection: uuid::Uuid) -> bool;
    fn can_manage_users(&self, ctx: &ExecutionContext) -> bool;
}

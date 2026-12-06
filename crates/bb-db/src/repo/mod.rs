//! Repositories: every SQL statement of the workspace, grouped by table
//! family. Each function takes `conn: &mut Conn` and returns
//! `bb_core::Result<T>`.
//!
//! | Module | Tables | Written for |
//! |---|---|---|
//! | [`entity`], [`alias`], [`edge`], [`card`] | `entity`, `entity_external_id`, `entity_alias`, `edge`; target-card facts | shared |
//! | [`models`] | `model_version` | shared |
//! | [`audit`] | `audit_log` (hash chain) | shared |
//! | [`settings`] | `deployment_setting`, `lexicon_state`, `site_stats` | shared |
//! | [`source`], [`crawl`] | `source_domain`, `source_doc`, `doc_entity`, `robots_cache`, `crawl_state`, `crawl_feed`, `fetch_budget`, `suppression` | 02 ingestion |
//! | [`chunk`], [`er`], [`lexicon`] | `chunk`, `chunk_mention`, `merge_candidate`, `entity_merge_log`, `lexicon_term` | 03 pipeline |
//! | [`analysis`], [`claim`] | `analysis_run`, `run_chunk`, `chunk_relevance`, `claim`, retrieval queries | 04 analysis (extraction) |
//! | [`assessment`], [`graph`] | `assessment`, `assessment_claim`, `entity_degree`, neighbourhood queries | 04 analysis (scoring) |
//! | [`learning`] | `train_label`, `weak_label`, `spot_check`, `ref_group` | 07 learning loop |
//! | [`review`], [`staff`], [`dispute`] | `review_action`, `review_claim_lock`, `staff_user`, `dispute`, `tip` (staff side) | 05 console |
//! | [`public`] | the `public_*` views and functions, public inserts | 06 public API |

pub mod alias;
pub mod analysis;
pub mod assessment;
pub mod audit;
pub mod card;
pub mod chunk;
pub mod claim;
pub mod crawl;
pub mod dispute;
pub mod edge;
pub mod entity;
pub mod er;
pub mod eval;
pub mod graph;
pub mod learning;
pub mod lexicon;
pub mod models;
pub mod public;
pub mod review;
pub mod settings;
pub mod source;
pub mod staff;

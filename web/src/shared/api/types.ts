/**
 * Short names for the public API schemas. The app imports types from here,
 * never from `public.d.ts` directly, so a regenerated `public.d.ts` with
 * different schema names is absorbed in one place.
 */
import type { components } from "./public";

type Schemas = components["schemas"];

export type AnalysisState = Schemas["AnalysisState"];
export type ConfidenceBand = Schemas["ConfidenceBand"];
export type ClaimType = Schemas["ClaimType"];
export type Polarity = Schemas["Polarity"];
export type ClaimRole = Schemas["ClaimRole"];
export type DatePrecision = Schemas["DatePrecision"];
export type EffectiveSource = Schemas["EffectiveSource"];
export type Reputation = Schemas["Reputation"];
export type NodeKind = Schemas["NodeKind"];
export type GraphEdgeKind = Schemas["GraphEdgeKind"];
export type ChangeCause = Schemas["ChangeCause"];
export type ClaimantRole = Schemas["ClaimantRole"];
export type DisputeState = Schemas["DisputeState"];
export type MethodStatus = Schemas["MethodStatus"];

export type BandSearchItem = Schemas["BandSearchItem"];
export type BandSearchPage = Schemas["BandSearchPage"];
export type Alias = Schemas["Alias"];
export type SameNameBand = Schemas["SameNameBand"];
export type ExternalProfile = Schemas["ExternalLink"];
export type BasisItem = Schemas["BasisItem"];
export type CoverageSource = Schemas["CoverageSource"];
export type Coverage = Schemas["Coverage"];
export type Temporal = Schemas["Temporal"];
export type Versions = Schemas["Versions"];
export type Assessment = Schemas["Assessment"];
export type Band = Schemas["Band"];
export type RelatedEntity = Schemas["RelatedEntity"];
export type EvidenceSource = Schemas["EvidenceSource"];
export type EvidenceItem = Schemas["EvidenceItem"];
export type EvidencePage = Schemas["EvidencePage"];
export type GraphNode = Schemas["GraphNode"];
export type GraphEdge = Schemas["GraphEdge"];
export type Graph = Schemas["Graph"];
export type HistoryItem = Schemas["HistoryItem"];
export type HistoryPage = Schemas["HistoryPage"];
export type RequestAnalysisAccepted = Schemas["RequestAnalysisAccepted"];
export type DisputeCreate = Schemas["DisputeCreate"];
export type DisputeCreated = Schemas["DisputeCreated"];
export type DisputeStatus = Schemas["DisputeStatus"];
export type TipCreate = Schemas["TipCreate"];
export type TipAccepted = Schemas["TipAccepted"];
export type SourceExcerpt = Schemas["SourceExcerpt"];
export type SourceRecord = Schemas["SourceRecord"];
export type Challenge = Schemas["Challenge"];
export type Meta = Schemas["Meta"];
export type MetaStats = Schemas["MetaStats"];
export type FieldError = Schemas["FieldError"];
export type Problem = Schemas["Problem"];

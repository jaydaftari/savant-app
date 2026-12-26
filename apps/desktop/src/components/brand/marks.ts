/**
 * Shared mark geometry for every Savant icon — plain data (paths, shapes, colors) per id.
 *
 * Consumed by the React icons (ServiceIcon, ProviderIcon, ModelIcon, ClientIcon, FileTypeIcon, Logo)
 * and by lib/glyphs.ts (standalone SVG strings for canvases and textures), so the two never drift.
 *
 * Semantics (light theme): data sources use brand-adjacent colors on a white tile; AI models and AI
 * apps are always in the violet AI family on a light violet tile; imported AI chats are the person's
 * data (a blue chat bubble, never violet).
 */
export type { Lod, Mark, MarkGradient, MarkShape, Paint, ShapeStyle } from "./mark-kit";
export { AI, AI_TILE, DATA_TILE, DETAIL_PX, HAIRLINE } from "./mark-kit";
export { SERVICE_MARKS, PROVIDER_MARKS, SERVICE_TONE, UNKNOWN_SOURCE_MARK } from "./marks-services";
export { MODEL_MARKS, CLIENT_MARKS, clientMark, monogramMark } from "./marks-ai";
export { FILE_MARKS, FILE_TONE } from "./marks-files";
export { LOGO_MARK, LOGO_BODY, LOGO_BALL, LOGO_BALL_BODY, LOGO_BALL_BODY_SMALL, LOGO_INK, LOGO_RING, LOGO_RING_STICKERS, LOGO_STICKER_COLORS } from "./marks-logo";
export { BALL_TIERS, BALL_VIEW, ballTier } from "./logo-ball";

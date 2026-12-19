/**
 * Pure 2D coordinate transform & hit-testing helpers for the Knowledge Graph canvas
 * (spec.md 10.6 & 18.3).
 */

export interface CanvasCamera {
  panX: number;
  panY: number;
  zoom: number;
}

export interface Point2D {
  x: number;
  y: number;
}

export interface CanvasNodePos {
  node_id: string;
  x: number;
  y: number;
}

export const MIN_ZOOM = 0.2;
export const MAX_ZOOM = 4.0;
export const DEFAULT_MAX_RENDER_NODES = 300;

export function clampZoom(zoom: number): number {
  if (!Number.isFinite(zoom) || zoom <= 0) {
    return 1.0;
  }
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, zoom));
}

export function worldToScreen(
  world: Point2D,
  camera: CanvasCamera,
  canvasWidth: number,
  canvasHeight: number,
): Point2D {
  return {
    x: (world.x + camera.panX) * camera.zoom + canvasWidth / 2,
    y: (world.y + camera.panY) * camera.zoom + canvasHeight / 2,
  };
}

export function screenToWorld(
  screen: Point2D,
  camera: CanvasCamera,
  canvasWidth: number,
  canvasHeight: number,
): Point2D {
  const z = clampZoom(camera.zoom);
  return {
    x: (screen.x - canvasWidth / 2) / z - camera.panX,
    y: (screen.y - canvasHeight / 2) / z - camera.panY,
  };
}

export function hitTestNode(
  screenPoint: Point2D,
  positions: readonly CanvasNodePos[],
  camera: CanvasCamera,
  canvasWidth: number,
  canvasHeight: number,
  hitRadiusPx = 16,
): string | null {
  const r2 = hitRadiusPx * hitRadiusPx;
  for (let i = positions.length - 1; i >= 0; i -= 1) {
    const pos = positions[i];
    const projected = worldToScreen({ x: pos.x, y: pos.y }, camera, canvasWidth, canvasHeight);
    const dx = screenPoint.x - projected.x;
    const dy = screenPoint.y - projected.y;
    if (dx * dx + dy * dy <= r2) {
      return pos.node_id;
    }
  }
  return null;
}

export function visibleWorldBounds(
  camera: CanvasCamera,
  canvasWidth: number,
  canvasHeight: number,
): { min_x: number; min_y: number; max_x: number; max_y: number; zoom: number } {
  const topLeft = screenToWorld({ x: 0, y: 0 }, camera, canvasWidth, canvasHeight);
  const bottomRight = screenToWorld(
    { x: canvasWidth, y: canvasHeight },
    camera,
    canvasWidth,
    canvasHeight,
  );
  return {
    min_x: Math.min(topLeft.x, bottomRight.x),
    min_y: Math.min(topLeft.y, bottomRight.y),
    max_x: Math.max(topLeft.x, bottomRight.x),
    max_y: Math.max(topLeft.y, bottomRight.y),
    zoom: clampZoom(camera.zoom),
  };
}

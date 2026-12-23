'use client';

import {
  Background,
  BackgroundVariant,
  Controls,
  EdgeLabelRenderer,
  Handle,
  Position,
  ReactFlow,
  useInternalNode,
  useNodesState,
  type Edge,
  type EdgeProps,
  type Node,
  type NodeProps,
} from '@xyflow/react';
import '@xyflow/react/dist/style.css';
import { memo, useEffect, useMemo, useRef, useState } from 'react';

import { sopEdges, type RoleView, type RunView } from '@/lib/runState';
import type { HandoffKind, Role, RoleKind, Sop } from '@/lib/types';
import { FlowBadge } from './FlowBadge';

export interface Pulse {
  id: number;
  edgeId: string;
  kind: HandoffKind;
  label: string;
}

type RoleNodeData = {
  role: Role;
  view: RoleView;
  stepIndex: number[];
  onApprove?: (approved: boolean, reason?: string) => void;
  onReview?: () => void;
};
type RoleNode = Node<RoleNodeData, 'role'>;
type HandoffEdgeData = { kind: HandoffKind; labels: string[]; pulses: Pulse[]; paired: boolean; live: boolean };
type HandoffEdge = Edge<HandoffEdgeData, 'handoff'>;

const NODE_W = 248;
const NODE_H = 124;

const KIND_LABEL: Record<RoleKind, string> = {
  orchestrator: 'ORCHESTRATOR',
  agent: 'AGENT',
  human: 'HUMAN',
  harness: 'HARNESS',
};

function KindIcon({ kind }: { kind: RoleKind }) {
  const p = { fill: 'none', stroke: 'currentColor', strokeWidth: 1.6, strokeLinecap: 'round', strokeLinejoin: 'round' } as const;
  switch (kind) {
    case 'orchestrator':
      return (
        <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" {...p}>
          <circle cx="12" cy="5" r="2.2" />
          <circle cx="5" cy="19" r="2.2" />
          <circle cx="19" cy="19" r="2.2" />
          <path d="M12 7.2v4.3M12 11.5 5.8 17M12 11.5l6.2 5.5" />
        </svg>
      );
    case 'human':
      return (
        <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" {...p}>
          <circle cx="12" cy="8" r="3.4" />
          <path d="M5 20c.8-3.6 3.5-5.5 7-5.5s6.2 1.900 7 5.500" />
        </svg>
      );
    case 'harness':
      return (
        <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" {...p}>
          <path d="M12 3 4.500 6v5.500c0 4.600 3.100 8 7.500 9.500 4.400-1.500 7.500-4.900 7.500-9.500V6z" />
          <path d="m8.800 12 2.300 2.300 4.200-4.600" />
        </svg>
      );
    default:
      return (
        <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" {...p}>
          <rect x="5" y="7" width="14" height="11" rx="3" />
          <path d="M12 7V4M9.500 12v1.500M14.500 12v1.500" />
        </svg>
      );
  }
}

const RoleNodeView = memo(function RoleNodeView({ data, selected }: NodeProps<RoleNode>) {
  const { role, view, stepIndex, onApprove, onReview } = data;
  const [rejecting, setRejecting] = useState(false);
  const [reason, setReason] = useState('');
  useEffect(() => {
    if (view.status !== 'waiting') {
      setRejecting(false);
      setReason('');
    }
  }, [view.status]);
  return (
    <div className={`node kind-${role.kind} is-${view.status}${selected ? ' is-selected' : ''}`}>
      <Handle type="target" position={Position.Top} className="node-handle" isConnectable={false} />
      <Handle type="source" position={Position.Bottom} className="node-handle" isConnectable={false} />
      <div className="node-head">
        <span className="node-icon">
          <KindIcon kind={role.kind} />
        </span>
        <div className="node-names">
          <span className="node-kind">
            {KIND_LABEL[role.kind]}
            {role.access === 'read' && (
              <span className="node-readonly" title="이 역할은 파일을 바꾸거나 명령을 실행할 수 없습니다. 하네스가 막습니다.">
                {' '}· READ-ONLY
              </span>
            )}
          </span>
          <span className="node-name">{role.name}</span>
        </div>
        <span className="node-steps">
          {stepIndex.map((n) => (
            <i key={n}>{n}</i>
          ))}
        </span>
      </div>
      <div className="node-title">{role.title}</div>
      <div className={`node-activity tone-${view.tone}`} title={view.activity}>
        {view.activity || '대기'}
      </div>
      {view.status === 'waiting' && onApprove ? (
        rejecting ? (
          // biome-ignore lint/a11y/noStaticElementInteractions: 누를 수 있는 요소가 아니다. 안쪽 입력 칸을 눌렀을 때 노드 선택으로 번지지 않게 막을 뿐이다
          // biome-ignore lint/a11y/useKeyWithClickEvents: 위와 같다. 키보드 동작은 안쪽 입력 칸과 버튼이 받는다
          <div className="node-reject nodrag" onClick={(e) => e.stopPropagation()}>
            <input
              className="node-reject-input"
              value={reason}
              onChange={(e) => setReason(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                  e.preventDefault();
                  onApprove(false, reason);
                } else if (e.key === 'Escape') {
                  e.stopPropagation();
                  setRejecting(false);
                }
              }}
              placeholder="반려 사유 (선택)"
              aria-label="반려 사유"
              maxLength={2000}
              // biome-ignore lint/a11y/noAutofocus: 사람이 "반려"를 눌러 연 칸이다. 바로 사유를 적게 한다
              autoFocus
            />
            <div className="node-approve">
              <button type="button" className="btn" onClick={() => onApprove(false, reason)}>
                반려 확정
              </button>
              <button type="button" className="btn btn-ghost" onClick={() => setRejecting(false)}>
                취소
              </button>
            </div>
          </div>
        ) : (
          <div className="node-approve nodrag">
            {onReview && <button type="button" className="btn" onClick={(e) => { e.stopPropagation(); onReview(); }}>시안 보기</button>}
            <button type="button"
              className="btn btn-primary"
              onClick={(e) => {
                e.stopPropagation(); // 노드 선택(타임라인 필터)까지 걸리지 않게
                onApprove(true);
              }}
            >
              <FlowBadge n={7} inline />
              승인
            </button>
            <button type="button"
              className="btn"
              onClick={(e) => {
                e.stopPropagation();
                setRejecting(true);
              }}
            >
              반려
            </button>
          </div>
        )
      ) : (
        (view.skills.length > 0 || view.blocked > 0 || view.retries > 0 || view.checks > 0) && (
          <div className="node-chips">
            {view.skills.map((s) => (
              <span key={s} className="chip chip-skill">
                {s}
              </span>
            ))}
            {view.checks > 0 && <span className="chip chip-ok">검증 {view.checks}</span>}
            {view.blocked > 0 && <span className="chip chip-bad">차단 {view.blocked}</span>}
            {view.retries > 0 && <span className="chip chip-warn">자가 수정 {view.retries}</span>}
          </div>
        )
      )}
    </div>
  );
});

interface Pt {
  x: number;
  y: number;
}

/** 중심에서 `toward` 를 향하는 선이 사각형 테두리와 만나는 점 */
function borderPoint(center: Pt, w: number, h: number, toward: Pt): Pt {
  const dx = toward.x - center.x;
  const dy = toward.y - center.y;
  if (dx === 0 && dy === 0) return center;
  const scale = Math.min(w / 2 / Math.abs(dx || 1e-6), h / 2 / Math.abs(dy || 1e-6));
  return { x: center.x + dx * scale, y: center.y + dy * scale };
}

const quad = (a: Pt, c: Pt, b: Pt, t: number): Pt => ({
  x: (1 - t) * (1 - t) * a.x + 2 * (1 - t) * t * c.x + t * t * b.x,
  y: (1 - t) * (1 - t) * a.y + 2 * (1 - t) * t * c.y + t * t * b.y,
});

/** 엣지를 따라 이동하는 인수인계 패킷 */
function Packet({ a, c, b, kind }: { a: Pt; c: Pt; b: Pt; kind: HandoffKind }) {
  const ref = useRef<SVGGElement>(null);
  const geo = useRef({ a, c, b });
  geo.current = { a, c, b };
  useEffect(() => {
    let frame = 0;
    const started = performance.now();
    // 움직임을 줄이도록 설정한 사용자에게는 이동 없이 도착 지점에서 잠깐 보여 주기만 한다.
    const still = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    const tick = (now: number) => {
      const raw = still ? 0.9 : Math.min(1, (now - started) / 1100);
      const t = raw < 0.5 ? 2 * raw * raw : 1 - (-2 * raw + 2) ** 2 / 2;
      const { a, c, b } = geo.current;
      const p = quad(a, c, b, t);
      if (ref.current) {
        ref.current.setAttribute('transform', `translate(${p.x} ${p.y})`);
        ref.current.style.opacity = raw > 0.92 ? String((1 - raw) / 0.080) : '1';
      }
      if (raw < 1 && !still) frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, []);
  return (
    <g ref={ref} className={`packet packet-${kind}`}>
      <circle r="11" className="packet-halo" />
      <circle r="4.500" className="packet-core" />
    </g>
  );
}

const HandoffEdgeView = memo(function HandoffEdgeView({ source, target, data }: EdgeProps<HandoffEdge>) {
  const s = useInternalNode(source);
  const t = useInternalNode(target);
  if (!s || !t || !data) return null;
  const rect = (n: NonNullable<typeof s>) => {
    const w = n.measured?.width ?? NODE_W;
    const h = n.measured?.height ?? NODE_H;
    const pos = n.internals.positionAbsolute;
    return { w, h, center: { x: pos.x + w / 2, y: pos.y + h / 2 } };
  };
  const rs = rect(s);
  const rt = rect(t);
  const dx = rt.center.x - rs.center.x;
  const dy = rt.center.y - rs.center.y;
  const len = Math.hypot(dx, dy) || 1;
  // 진행 방향의 왼쪽 법선. 왕복 쌍(검증 요청/진단)은 서로 반대쪽으로 벌어진다.
  const nx = -dy / len;
  const ny = dx / len;
  const shift = data.paired ? 13 : 0;
  const pad = 7;
  const a0 = borderPoint(rs.center, rs.w + pad * 2, rs.h + pad * 2, rt.center);
  const b0 = borderPoint(rt.center, rt.w + pad * 2 + 10, rt.h + pad * 2 + 10, rs.center);
  const a = { x: a0.x + nx * shift, y: a0.y + ny * shift };
  const b = { x: b0.x + nx * shift, y: b0.y + ny * shift };
  const bend = data.paired ? 16 : Math.min(26, len * 0.060);
  const c = { x: (a.x + b.x) / 2 + nx * bend, y: (a.y + b.y) / 2 + ny * bend };
  const path = `M ${a.x} ${a.y} Q ${c.x} ${c.y} ${b.x} ${b.y}`;
  const mid = quad(a, c, b, 0.500);
  const angle = (Math.atan2(b.y - c.y, b.x - c.x) * 180) / Math.PI;
  const active = data.pulses.length > 0;
  return (
    <>
      <g className={`edge edge-${data.kind}${active ? ' is-active' : ''}${data.live ? ' is-live' : ''}`}>
        <path d={path} className="edge-glow" />
        <path d={path} className="edge-line" />
        <path d="M -9 -4.500 L 0 0 L -9 4.500 Z" className="edge-arrow" transform={`translate(${b.x} ${b.y}) rotate(${angle})`} />
        {data.pulses.map((p) => (
          <Packet key={p.id} a={a} c={c} b={b} kind={p.kind} />
        ))}
      </g>
      <EdgeLabelRenderer>
        <div
          className={`edge-label edge-label-${data.kind}${active ? ' is-active' : ''}${data.live ? ' is-live' : ''}`}
          style={{ transform: `translate(-50%, -50%) translate(${mid.x}px, ${mid.y}px)` }}
        >
          {active ? data.pulses[data.pulses.length - 1].label : data.labels.join(' · ')}
        </div>
      </EdgeLabelRenderer>
    </>
  );
});

const nodeTypes = { role: RoleNodeView };
const edgeTypes = { handoff: HandoffEdgeView };

function fallbackPosition(index: number): { x: number; y: number } {
  return { x: (index % 4) * 300, y: Math.floor(index / 4) * 210 };
}

export function Graph({
  sop,
  run,
  pulses,
  usedEdges,
  selected,
  onSelect,
  onApprove,
  onReview,
}: {
  sop: Sop;
  run: RunView;
  pulses: Pulse[];
  usedEdges: Set<string>;
  selected: string | null;
  onSelect: (roleId: string | null) => void;
  onApprove: (approved: boolean, reason?: string) => void;
  onReview?: () => void;
}) {
  const [nodes, setNodes, onNodesChange] = useNodesState<RoleNode>([]);

  // SOP 가 바뀌면 배치를 새로 잡는다. 사용자가 끌어 옮긴 위치는 같은 SOP 안에서 유지된다.
  // biome-ignore lint/correctness/useExhaustiveDependencies: 노드는 SOP 가 바뀔 때만 새로 놓는다(사람이 옮긴 자리를 지킨다). 실행 상태는 그릴 때 노드에 입힌다(viewNodes)
  useEffect(() => {
    setNodes(
      sop.roles.map((role, i) => ({
        id: role.id,
        type: 'role' as const,
        position: role.position ?? fallbackPosition(i),
        data: { role, view: run.roles[role.id], stepIndex: [] },
      })),
    );
  }, [sop.id]);

  const stepIndex = useMemo(() => {
    const map: Record<string, number[]> = {};
    sop.steps.forEach((s, i) => {
      map[s.role] = [...(map[s.role] ?? []), i + 1];
    });
    return map;
  }, [sop]);

  const viewNodes = useMemo(
    () =>
      nodes.map((n) => ({
        ...n,
        selected: n.id === selected,
        data: {
          ...n.data,
          view: run.roles[n.id] ?? n.data.view,
          stepIndex: stepIndex[n.id] ?? [],
          onApprove: run.approval?.role === n.id ? onApprove : undefined,
          onReview: run.approval?.role === n.id ? onReview : undefined,
        },
      })),
    [nodes, run, selected, stepIndex, onApprove, onReview],
  );

  const edges = useMemo<HandoffEdge[]>(() => {
    const specs = sopEdges(sop);
    return specs.map((e) => ({
      id: e.id,
      source: e.source,
      target: e.target,
      type: 'handoff' as const,
      data: {
        kind: e.kind,
        labels: e.labels,
        pulses: pulses.filter((p) => p.edgeId === e.id),
        paired: specs.some((o) => o.source === e.target && o.target === e.source),
        live: usedEdges.has(e.id),
      },
    }));
  }, [sop, pulses, usedEdges]);

  return (
    <ReactFlow
      nodes={viewNodes}
      edges={edges}
      nodeTypes={nodeTypes}
      edgeTypes={edgeTypes}
      onNodesChange={onNodesChange}
      onNodeClick={(_, node) => onSelect(node.id === selected ? null : node.id)}
      onPaneClick={() => onSelect(null)}
      nodesConnectable={false}
      deleteKeyCode={null}
      fitView
      fitViewOptions={{ padding: 0.120 }}
      minZoom={0.350}
      maxZoom={1.600}
    >
      <Background variant={BackgroundVariant.Dots} gap={22} size={1.200} color="var(--grid)" />
      <Controls showInteractive={false} position="bottom-left" />
    </ReactFlow>
  );
}

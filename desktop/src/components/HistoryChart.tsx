import {useEffect, useMemo, useRef, useState} from 'react'
import * as echarts from 'echarts/core'
import {LineChart} from 'echarts/charts'
import {GridComponent, TooltipComponent} from 'echarts/components'
import {CanvasRenderer} from 'echarts/renderers'
import type {EChartsCoreOption} from 'echarts/core'
import {formatLocalTimestamp, getLocalTimeZone} from '../time.mjs'
import {formatExactUnsignedBytes, formatSmartUnsignedBytes} from '../snapshot.mjs'
import {
  buildFolderPlotPoints,
  buildVolumePlotPoints,
  downsamplePreservingExtrema,
  type HistoryRange,
  type HistorySeriesView,
} from '../history.mjs'

echarts.use([LineChart, GridComponent, TooltipComponent, CanvasRenderer])

type SeriesKind = 'folder' | 'volume'

interface HistoryChartProps {
  history: HistorySeriesView
  range: HistoryRange
  onRangeChange: (next: HistoryRange) => void
  isDark: boolean
  reducedMotion: boolean
  timeZone?: string
}

const RANGE_OPTIONS: Array<{value: HistoryRange; label: string}> = [
  {value: '24h', label: '24 hours'},
  {value: '7d', label: '7 days'},
  {value: '30d', label: '30 days'},
]

const SERIES_OPTIONS: Array<{value: SeriesKind; label: string}> = [
  {value: 'folder', label: 'Folder allocated'},
  {value: 'volume', label: 'Drive available'},
]

export function HistoryChart({
  history,
  range,
  onRangeChange,
  isDark,
  reducedMotion,
  timeZone,
}: HistoryChartProps) {
  const tz = useMemo(() => timeZone || getLocalTimeZone(), [timeZone])
  const [seriesKind, setSeriesKind] = useState<SeriesKind>('folder')
  const containerRef = useRef<HTMLDivElement | null>(null)
  const chartRef = useRef<echarts.ECharts | null>(null)

  const rawPoints = useMemo(() => {
    if (seriesKind === 'folder') {
      return buildFolderPlotPoints(history.folderSnapshots)
    }
    return buildVolumePlotPoints(history.volumeSamples)
  }, [history, seriesKind])

  const plotPoints = useMemo(() => downsamplePreservingExtrema(rawPoints, 180), [rawPoints])
  const validCount = useMemo(() => rawPoints.filter((p) => !p.isGap && p.bytes !== null).length, [rawPoints])
  const gapCount = useMemo(() => rawPoints.filter((p) => p.isGap).length, [rawPoints])

  const tableRows = useMemo(() => {
    // Keep keyboard-accessible table bounded while showing latest observations & gaps.
    return [...rawPoints].reverse().slice(0, 60)
  }, [rawPoints])

  useEffect(() => {
    if (validCount < 1) return
    const el = containerRef.current
    if (!el) return
    const instance = echarts.init(el, undefined, {renderer: 'canvas'})
    chartRef.current = instance
    const observer = new ResizeObserver(() => instance.resize())
    observer.observe(el)
    return () => {
      observer.disconnect()
      instance.dispose()
      chartRef.current = null
    }
  }, [validCount])

  useEffect(() => {
    const instance = chartRef.current
    if (!instance || validCount < 1) return

    const color =
      seriesKind === 'folder'
        ? isDark
          ? '#64edc1'
          : '#047e64'
        : isDark
          ? '#a6b4cb'
          : '#475569'
    const textMuted = isDark ? '#a1a9b7' : '#556170'
    const gridColor = isDark ? 'rgba(255, 255, 255, 0.08)' : 'rgba(20, 37, 60, 0.09)'
    const axisLineColor = isDark ? 'rgba(255, 255, 255, 0.14)' : 'rgba(20, 37, 60, 0.16)'
    const tooltipBg = isDark ? '#1c2028' : '#ffffff'
    const tooltipText = isDark ? '#f0f2f6' : '#141d26'

    const chartData = plotPoints.map((p) => [p.ms, p.plotGb])

    const option: EChartsCoreOption = {
      animation: !reducedMotion,
      grid: {
        top: 16,
        right: 18,
        bottom: 28,
        left: 72,
      },
      tooltip: {
        trigger: 'axis',
        confine: true,
        backgroundColor: tooltipBg,
        borderColor: axisLineColor,
        borderWidth: 1,
        textStyle: {color: tooltipText, fontSize: 12},
        formatter: (params: unknown) => {
          const list = Array.isArray(params) ? params : [params]
          const first = list[0] as {dataIndex?: number} | undefined
          const idx = typeof first?.dataIndex === 'number' ? first.dataIndex : -1
          const pt = plotPoints[idx]
          if (!pt) return ''
          const time = formatLocalTimestamp(pt.ms, tz)
          if (pt.isGap || pt.bytes === null) {
            return `${time}<br/>No measurements during this period.`
          }
          const originNote = pt.origin ? ` (${pt.origin})` : ''
          return `${time}${originNote}<br/>${formatSmartUnsignedBytes(pt.bytes)}<br/>${formatExactUnsignedBytes(pt.bytes)}`
        },
      },
      xAxis: {
        type: 'time',
        axisLine: {lineStyle: {color: axisLineColor}},
        axisTick: {show: false},
        axisLabel: {
          color: textMuted,
          fontSize: 11,
          hideOverlap: true,
          formatter: (val: number) => formatLocalTimestamp(val, tz),
        },
        splitLine: {show: false},
      },
      yAxis: {
        type: 'value',
        scale: true,
        axisLine: {show: false},
        axisTick: {show: false},
        axisLabel: {
          color: textMuted,
          fontSize: 11,
          formatter: (val: number) => `${val.toFixed(val < 1 ? 3 : 2)} GB`,
        },
        splitLine: {lineStyle: {color: gridColor}},
      },
      series: [
        {
          type: 'line',
          name: seriesKind === 'folder' ? 'Folder allocated' : 'Drive available',
          data: chartData,
          showSymbol: chartData.length <= 40,
          symbol: 'circle',
          symbolSize: 5,
          smooth: false,
          connectNulls: false,
          lineStyle: {color, width: 2},
          itemStyle: {color},
        },
      ],
    }

    instance.setOption(option, {notMerge: true})
  }, [plotPoints, seriesKind, isDark, reducedMotion, tz, validCount])

  return (
    <div
      className="rounded-xl border p-4 space-y-3"
      style={{backgroundColor: 'var(--panel)', borderColor: 'var(--border)'}}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div
          role="tablist"
          aria-label="History series"
          className="inline-flex items-center gap-0.5 rounded-lg p-0.5"
          style={{backgroundColor: 'var(--panel-alt)'}}
        >
          {SERIES_OPTIONS.map((opt) => {
            const active = seriesKind === opt.value
            return (
              <button
                key={opt.value}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setSeriesKind(opt.value)}
                className="wg-control wg-seg-btn rounded-md border px-2.5 py-1 text-xs font-medium cursor-pointer"
              >
                {opt.label}
              </button>
            )
          })}
        </div>

        <div
          role="radiogroup"
          aria-label="History range"
          className="inline-flex items-center gap-0.5 rounded-lg p-0.5"
          style={{backgroundColor: 'var(--panel-alt)'}}
        >
          {RANGE_OPTIONS.map((opt) => {
            const active = range === opt.value
            return (
              <button
                key={opt.value}
                type="button"
                role="radio"
                aria-checked={active}
                onClick={() => onRangeChange(opt.value)}
                className="wg-control wg-seg-btn rounded-md border px-2 py-1 text-xs font-medium cursor-pointer"
              >
                {opt.label}
              </button>
            )
          })}
        </div>
      </div>

      <p className="text-[11px]" style={{color: 'var(--dim)'}}>
        {seriesKind === 'folder'
          ? 'Allocated size inside this remembered folder (breaks show gaps, pauses, or incomplete scans).'
          : 'Independent free space across the whole drive (other apps and files affect this line).'}
        {gapCount > 0 ? ` ${gapCount} ${gapCount === 1 ? 'gap' : 'gaps'} shown.` : ''}
      </p>

      {validCount === 0 ? (
        <div
          className="h-32 flex items-center justify-center rounded-lg border text-xs px-4 text-center"
          style={{
            backgroundColor: 'var(--bg)',
            borderColor: 'var(--border)',
            color: 'var(--muted)',
          }}
        >
          {seriesKind === 'folder'
            ? 'No folder measurements in this range yet.'
            : 'No automatic drive-space samples in this range yet.'}
        </div>
      ) : (
        <div
          ref={containerRef}
          className="h-44 w-full"
          role="img"
          aria-label={
            seriesKind === 'folder'
              ? `Storage timeline of folder allocated size over the last ${range}`
              : `Storage timeline of drive available space over the last ${range}`
          }
        />
      )}

      {tableRows.length > 0 && (
        <details className="text-xs" style={{color: 'var(--muted)'}}>
          <summary className="cursor-pointer select-none font-medium">
            Show data points ({rawPoints.length})
          </summary>
          <div className="mt-2 max-h-48 overflow-auto rounded-lg border" style={{borderColor: 'var(--border)'}}>
            <table className="w-full text-[11px] border-collapse">
              <thead>
                <tr
                  className="text-left border-b"
                  style={{color: 'var(--muted)', borderColor: 'var(--border)', backgroundColor: 'var(--bg)'}}
                >
                  <th className="py-1.5 px-2.5 font-medium">Time</th>
                  <th className="py-1.5 px-2.5 font-medium">Origin</th>
                  <th className="py-1.5 px-2.5 font-medium text-right">Value</th>
                </tr>
              </thead>
              <tbody>
                {tableRows.map((row, idx) => (
                  <tr key={`${row.ms}-${idx}`} className="border-b last:border-b-0" style={{borderColor: 'var(--border)'}}>
                    <td className="py-1 px-2.5 tabular-nums whitespace-nowrap">
                      {formatLocalTimestamp(row.ms, tz)}
                    </td>
                    <td className="py-1 px-2.5 capitalize">{row.isGap ? 'Gap' : row.origin ?? '—'}</td>
                    <td className="py-1 px-2.5 text-right font-mono-num whitespace-nowrap">
                      {row.isGap || row.bytes === null
                        ? 'No measurements during this period.'
                        : formatExactUnsignedBytes(row.bytes)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </details>
      )}
    </div>
  )
}

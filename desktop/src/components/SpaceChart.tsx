import {useEffect, useRef} from 'react'
import * as echarts from 'echarts/core'
import {LineChart} from 'echarts/charts'
import {
  GridComponent,
  MarkAreaComponent,
  MarkPointComponent,
  TooltipComponent,
} from 'echarts/components'
import {CanvasRenderer} from 'echarts/renderers'
import type {EChartsCoreOption} from 'echarts/core'
import {bytesToDecimalGbNumber, formatElapsedMs} from '../format.mjs'
import type {ScanInterval} from '../session.mjs'

echarts.use([
  LineChart,
  GridComponent,
  TooltipComponent,
  MarkPointComponent,
  MarkAreaComponent,
  CanvasRenderer,
])

interface SpaceChartProps {
  points: Array<[number, number | null]>
  peak?: {ms: number; bytes: bigint}
  scanIntervals?: ScanInterval[]
  isDark: boolean
  reducedMotion: boolean
  ariaLabel: string
}

function chooseAxisDecimals(points: Array<[number, number | null]>): number {
  let maxAbs = 0
  let minVal = Infinity
  let maxVal = -Infinity
  for (const [, value] of points) {
    if (value === null) continue
    const abs = Math.abs(value)
    if (abs > maxAbs) maxAbs = abs
    if (value < minVal) minVal = value
    if (value > maxVal) maxVal = value
  }
  const span = Number.isFinite(minVal) && Number.isFinite(maxVal) ? maxVal - minVal : 0
  const reference = span > 0 ? Math.min(maxAbs, span * 2) : maxAbs
  if (reference === 0 || reference >= 0.05) return 2
  if (reference >= 0.005) return 3
  if (reference >= 0.0005) return 4
  return 6
}

export function SpaceChart({
  points,
  peak,
  scanIntervals = [],
  isDark,
  reducedMotion,
  ariaLabel,
}: SpaceChartProps) {
  const containerRef = useRef<HTMLDivElement | null>(null)
  const chartRef = useRef<echarts.ECharts | null>(null)

  useEffect(() => {
    const el = containerRef.current
    if (!el) return

    const instance = echarts.init(el, undefined, {renderer: 'canvas'})
    chartRef.current = instance

    const observer = new ResizeObserver(() => {
      instance.resize()
    })
    observer.observe(el)

    return () => {
      observer.disconnect()
      instance.dispose()
      chartRef.current = null
    }
  }, [])

  useEffect(() => {
    const instance = chartRef.current
    if (!instance) return

    const accent = isDark ? '#64edc1' : '#047e64'
    const textMuted = isDark ? '#a1a9b7' : '#556170'
    const gridColor = isDark ? 'rgba(255, 255, 255, 0.08)' : 'rgba(20, 37, 60, 0.09)'
    const axisLineColor = isDark ? 'rgba(255, 255, 255, 0.14)' : 'rgba(20, 37, 60, 0.16)'
    const tooltipBg = isDark ? '#1c2028' : '#ffffff'
    const tooltipText = isDark ? '#f0f2f6' : '#141d26'
    const areaTop = isDark ? 'rgba(100, 237, 193, 0.18)' : 'rgba(4, 126, 100, 0.14)'
    const areaBottom = isDark ? 'rgba(100, 237, 193, 0.01)' : 'rgba(4, 126, 100, 0.01)'
    const bandColor = isDark ? 'rgba(132, 174, 255, 0.14)' : 'rgba(39, 103, 186, 0.11)'

    const yDecimals = chooseAxisDecimals(points)
    const lastMs = points.length > 0 ? points[points.length - 1][0] : 0
    const subSecondOnly = lastMs > 0 && lastMs < 1000
    const peakValue = peak ? bytesToDecimalGbNumber(peak.bytes) : null

    const seriesItem: Record<string, unknown> = {
      type: 'line',
      name: 'Change from start',
      data: points,
      showSymbol: points.length <= 24,
      symbol: 'circle',
      symbolSize: 5,
      smooth: false,
      connectNulls: false,
      lineStyle: {
        color: accent,
        width: 2,
      },
      itemStyle: {
        color: accent,
      },
      areaStyle: {
        color: new echarts.graphic.LinearGradient(0, 0, 0, 1, [
          {offset: 0, color: areaTop},
          {offset: 1, color: areaBottom},
        ]),
      },
    }

    if (peak && peakValue !== null) {
      seriesItem.markPoint = {
        symbol: 'circle',
        symbolSize: 10,
        itemStyle: {
          color: accent,
          borderColor: isDark ? '#14171d' : '#ffffff',
          borderWidth: 2,
        },
        label: {
          show: true,
          position: 'top',
          formatter: () => 'Peak',
          color: textMuted,
          fontSize: 11,
          distance: 8,
        },
        data: [{name: 'Peak', coord: [peak.ms, peakValue]}],
      }
    }

    if (scanIntervals.length > 0) {
      seriesItem.markArea = {
        silent: true,
        itemStyle: {
          color: bandColor,
        },
        data: scanIntervals.map((interval) => [
          {xAxis: interval.startMs},
          {xAxis: Math.max(interval.endMs, interval.startMs + (subSecondOnly ? 1 : 120))},
        ]),
      }
    }

    const xAxis: Record<string, unknown> = {
      type: 'value',
      min: 0,
      axisLine: {lineStyle: {color: axisLineColor}},
      axisTick: {show: false},
      axisLabel: {
        color: textMuted,
        fontSize: 11,
        hideOverlap: true,
        formatter: (val: number) =>
          subSecondOnly ? `${Math.round(val)} ms` : formatElapsedMs(val),
      },
      splitLine: {show: false},
    }
    if (!subSecondOnly) {
      xAxis.minInterval = 1000
    }
    if (peak && lastMs > 0) {
      xAxis.max = subSecondOnly ? lastMs : Math.ceil(lastMs / 1000) * 1000
    }

    const option: EChartsCoreOption = {
      animation: !reducedMotion,
      grid: {
        top: peak ? 30 : 16,
        right: 22,
        bottom: 30,
        left: 72,
      },
      tooltip: {
        trigger: 'axis',
        confine: true,
        backgroundColor: tooltipBg,
        borderColor: axisLineColor,
        borderWidth: 1,
        textStyle: {
          color: tooltipText,
          fontSize: 12,
        },
        formatter: (params: unknown) => {
          const list = Array.isArray(params) ? params : [params]
          const first = list[0] as {data?: [number, number | null]} | undefined
          const datum = first?.data
          if (!datum) return ''
          const time = subSecondOnly ? `${datum[0]} ms` : formatElapsedMs(datum[0])
          if (datum[1] === null) {
            return `${time} — Missing reading`
          }
          const num = datum[1]
          return `${time} — ${num.toFixed(yDecimals)} GB`
        },
      },
      xAxis,
      yAxis: {
        type: 'value',
        scale: true,
        axisLine: {show: false},
        axisTick: {show: false},
        axisLabel: {
          color: textMuted,
          fontSize: 11,
          formatter: (val: number) => `${val.toFixed(yDecimals)} GB`,
        },
        splitLine: {
          lineStyle: {color: gridColor},
        },
      },
      series: [seriesItem],
    }

    instance.setOption(option, {notMerge: true})
  }, [points, peak, scanIntervals, isDark, reducedMotion])

  return <div ref={containerRef} className="h-56 w-full" role="img" aria-label={ariaLabel} />
}

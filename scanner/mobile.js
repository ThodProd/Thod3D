"use strict"
const el = id => document.getElementById(id)
const video = el("video")
const analysis = document.createElement("canvas")
analysis.width = 80
analysis.height = 60
const work = analysis.getContext("2d", { willReadFrequently: true })
const capture = document.createElement("canvas")
const queue = new Map()
const sectors = new Set()
const presets = {
  small: ["Снимите 2–3 круга на разных высотах. Держите объект в центре кадра.", 40],
  large: ["Снимайте крупные стороны по участкам и оставляйте общие детали в соседних кадрах.", 60],
  detail: ["Сначала снимите объект целиком, затем сделайте несколько проходов вблизи.", 75],
  free: ["Меняйте угол постепенно. Следующий кадр должен захватывать часть предыдущего.", 32],
  levels: ["Снимите круг на среднем уровне, затем пройдите выше и ниже.", 60],
}
let db, stream, sending = false, auto = false, busy = false
let saved = {}, rejected = 0, finished = false, lastPixels, lastTime = 0
let initialYaw, yaw, retries = 0
let rendered = ""
let processingClip = false, cancelClip = false

function status(message) { el("feedback").textContent = message }
function mode() { return el("mode").value }
function refreshGuide() { el("guide").textContent = presets[mode()][0] }
function update() {
  const sent = Object.keys(saved).length
  el("counts").textContent = `На ПК: ${sent} · В очереди: ${queue.size} · Пропущено: ${rejected}. Ориентир: ${presets[mode()][1]} кадров.`
  el("finish").disabled = sent < 12 || queue.size > 0 || sending || finished || processingClip
  el("finish").hidden = finished
  el("resume").hidden = !finished
  el("shot").disabled = !stream || busy || finished || processingClip
  el("auto").disabled = !stream || finished || processingClip
  el("enable").disabled = finished || processingClip
  el("enable").hidden = !autoAvailable || Boolean(stream)
  el("auto").hidden = !stream
  el("stop-camera").hidden = !stream
  el("clip-progress").hidden = !processingClip
  for (const id of ["record-video", "choose-video", "photos", "gallery", "mode", "quality"]) {
    el(id).disabled = processingClip || finished
  }
  el("auto").setAttribute("aria-pressed", String(auto))
  el("auto").textContent = auto ? "Пауза автосъёмки" : "Автосъёмка"
  for (let i = 0; i < 12; i++) el("angles").children[i].classList.toggle("hit", sectors.has(i))
}
function renderPhotos() {
  const thumbs = el("thumbs")
  const ids = Object.keys(saved).sort().slice(-8).reverse()
  const signature = ids.join("/") + String(finished)
  if (signature === rendered) return
  rendered = signature
  thumbs.replaceChildren()
  for (const id of ids) {
    const cell = document.createElement("div")
    const image = document.createElement("img")
    image.loading = "lazy"
    image.alt = "Переданный кадр"
    image.src = "thumb/" + id
    const del = document.createElement("button")
    del.textContent = "Удалить"
    del.disabled = finished
    del.addEventListener("click", async () => {
      try { setState(await request("frame/" + id, { method: "DELETE" })) }
      catch (err) { status(err.message) }
    })
    cell.append(image, del)
    thumbs.append(cell)
  }
}
function setState(data) { saved = data.photos || {}; finished = data.finished; update(); renderPhotos() }
async function request(path, options) {
  const controller = new AbortController()
  const timeout = setTimeout(() => controller.abort(), 30000)
  try {
    const response = await fetch(path, { ...options, cache: "no-store", signal: controller.signal })
    const data = await response.json()
    if (!response.ok) throw Object.assign(new Error(data.message || "Компьютер не принял запрос"), { permanent: response.status === 422 })
    return data
  } finally { clearTimeout(timeout) }
}
async function connect() {
  try {
    setState(await request("status"))
    el("network").textContent = "Компьютер подключён"
    flush()
  } catch { el("network").textContent = "Соединение прервано. Повторное подключение…" }
}
function openQueue() {
  return new Promise(resolve => {
    if (!window.indexedDB) return resolve()
    const open = indexedDB.open("thod3d-scan", 1)
    open.onupgradeneeded = () => open.result.createObjectStore("frames", { keyPath: "key" })
    open.onerror = () => resolve()
    open.onsuccess = () => {
      db = open.result
      const query = db.transaction("frames").objectStore("frames").getAll()
      query.onerror = () => resolve()
      query.onsuccess = () => {
        for (const row of query.result) if (row.session === location.pathname) queue.set(row.id, row)
        resolve()
      }
    }
  })
}
function persist(row, remove = false) {
  if (!db) return Promise.resolve()
  return new Promise(resolve => {
    const tx = db.transaction("frames", "readwrite")
    const store = tx.objectStore("frames")
    if (remove) store.delete(row.key); else store.put(row)
    tx.oncomplete = tx.onabort = tx.onerror = () => resolve()
  })
}
async function store(blob, scanMode = mode()) {
  if (queue.size >= 26) {
    status("Очередь заполнена. Дождитесь передачи кадров.")
    return false
  }
  const nonce = Array.from(crypto.getRandomValues(new Uint8Array(6)), b => b.toString(16).padStart(2, "0")).join("")
  const id = Date.now().toString(36) + "-" + nonce
  const row = { id, key: location.pathname + id, session: location.pathname, blob, mode: scanMode }
  queue.set(id, row)
  await persist(row)
  update()
  flush()
  return true
}
async function flush() {
  if (sending || finished || !queue.size) return
  sending = true
  update()
  try {
    for (const [id, row] of queue) {
      try {
        const headers = { "Content-Type": row.blob.type, "X-Scan-Mode": row.mode }
        if (crypto.subtle) {
          const digest = await crypto.subtle.digest("SHA-256", await row.blob.arrayBuffer())
          headers["X-Photo-Sha256"] = Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("")
        }
        const photo = await request("frame/" + id, { method: "POST", headers, body: row.blob })
        saved[photo.id] = photo
        retries = 0
      } catch (err) {
        if (!err.permanent) {
          retries++
          status("Передача приостановлена. Кадры останутся в очереди до восстановления связи.")
          setTimeout(flush, Math.min(12000, 1000 * 2 ** Math.min(retries, 4)))
          break
        }
        rejected++
        status(err.message)
      }
      queue.delete(id)
      await persist(row, true)
      update()
      renderPhotos()
    }
  } finally { sending = false; update() }
}
function orientation(event) {
  if (Number.isFinite(event.alpha)) {
    initialYaw ??= event.alpha
    yaw = ((event.alpha - initialYaw) % 360 + 360) % 360
    el("angle-note").textContent = "Ракурсы по ориентации телефона. Это приблизительная оценка, зависящая от положения телефона."
  }
}
async function camera() {
  try {
    if (stream || finished || processingClip) return
    if (typeof DeviceOrientationEvent !== "undefined" && typeof DeviceOrientationEvent.requestPermission === "function") {
      DeviceOrientationEvent.requestPermission().catch(() => {})
    }
    const width = +el("quality").value
    stream = await navigator.mediaDevices.getUserMedia({ audio: false, video: { facingMode: "environment", width: { ideal: width } } })
    video.srcObject = stream
    video.hidden = false
    await video.play()
    const settings = stream.getVideoTracks()[0].getSettings()
    el("camera-note").textContent = `${settings.width || video.videoWidth} × ${settings.height || video.videoHeight} · Задняя камера`
    lastPixels = undefined
    lastTime = 0
    auto = true
    status("Автосъёмка началась. Медленно двигайтесь вокруг объекта.")
    update()
  } catch (err) {
    stopCamera()
    status("Не удалось открыть живую камеру. Запишите одно видео или выберите его из галереи.")
  }
}
function stopCamera() {
  stream?.getTracks().forEach(track => track.stop())
  stream = undefined
  auto = false
  video.srcObject = null
  video.hidden = true
  update()
}
function measure(source, previous) {
  work.drawImage(source, 0, 0, 80, 60)
  const rgba = work.getImageData(0, 0, 80, 60).data
  const pixels = new Float32Array(4800)
  let brightness = 0, change = 0, sharp = 0
  for (let i = 0; i < pixels.length; i++) {
    const k = i * 4
    const y = 0.21 * rgba[k] + 0.72 * rgba[k + 1] + 0.07 * rgba[k + 2]
    pixels[i] = y
    brightness += y
    if (previous) change += Math.abs(y - previous[i])
  }
  for (let y = 1; y < 59; y++) for (let x = 1; x < 79; x++) {
    const i = y * 80 + x
    sharp += (pixels[i] * 4 - pixels[i - 1] - pixels[i + 1] - pixels[i - 80] - pixels[i + 80]) ** 2
  }
  return { pixels, brightness: brightness / 4800, change: change / 4800, sharp: sharp / 4524 }
}
function frameBlob(source, resolution) {
  const size = Math.min(1, resolution / Math.max(source.videoWidth, source.videoHeight))
  capture.width = Math.round(source.videoWidth * size)
  capture.height = Math.round(source.videoHeight * size)
  capture.getContext("2d").drawImage(source, 0, 0, capture.width, capture.height)
  return new Promise(resolve => capture.toBlob(resolve, "image/jpeg", 0.94))
}
async function shoot(automatic) {
  if (busy || !stream || finished || processingClip || video.readyState < 2 || queue.size >= 26) return
  const result = measure(video, lastPixels)
  const feedback = result.brightness < 32 ? "Добавьте рассеянный свет."
    : result.sharp < 42 ? "Кадр размыт. Остановите телефон на секунду."
    : lastPixels && result.change < 3.3 ? "Сместите телефон к следующему ракурсу."
    : lastPixels && result.change > 38 && performance.now() - lastTime < 2600 ? "Поверните медленнее и оставьте часть прошлого ракурса."
    : null
  if (automatic && feedback) {
    status(feedback)
    return
  }
  busy = true
  update()
  try {
    lastPixels = result.pixels
    lastTime = performance.now()
    if (Number.isFinite(yaw)) sectors.add(Math.floor(yaw / 30))
    const blob = await frameBlob(video, +el("quality").value)
    if (blob) { await store(blob); status(feedback || "Кадр принят. Переместитесь немного в сторону.") }
  } finally { busy = false; update() }
}
function waitForVideo(source, name, start) {
  return new Promise((resolve, reject) => {
    const clear = () => {
      clearTimeout(timeout)
      source.removeEventListener(name, success)
      source.removeEventListener("error", failed)
    }
    const success = () => { clear(); resolve() }
    const failed = () => {
      clear()
      reject(new Error("Телефон не смог прочитать этот видеофайл. Попробуйте другое видео, например MP4."))
    }
    const timeout = setTimeout(failed, 12000)
    source.addEventListener(name, success, { once: true })
    source.addEventListener("error", failed, { once: true })
    start()
  })
}
async function seek(source, time) {
  if (source.readyState >= 2 && Math.abs(source.currentTime - time) < 0.002) return
  await waitForVideo(source, "seeked", () => { source.currentTime = time })
}
async function useVideo(file) {
  if (!file || processingClip || busy || finished) return
  if (file.size > 512 * 1024 * 1024) {
    status("Выберите видео до 512 МиБ. Обычно достаточно 25–45 секунд.")
    return
  }
  stopCamera()
  processingClip = true
  cancelClip = false
  el("clip-bar").value = 0
  update()
  const source = document.createElement("video")
  source.hidden = true
  source.muted = true
  source.playsInline = true
  source.preload = "auto"
  document.body.append(source)
  const url = URL.createObjectURL(file)
  let selected = 0, skipped = 0, previous
  try {
    status("Читается видео…")
    await waitForVideo(source, "loadedmetadata", () => { source.src = url })
    const duration = source.duration
    if (!Number.isFinite(duration) || duration < 3 || duration > 180 || source.videoWidth < 128 || source.videoHeight < 128) {
      throw new Error("Нужно видео длительностью от 3 секунд до 3 минут.")
    }
    const scanMode = mode()
    const resolution = +el("quality").value
    const samples = Math.min(presets[scanMode][1], Math.max(12, Math.floor(duration / 0.63)))
    const segment = duration / samples
    for (let i = 0; i < samples && !cancelClip; i++) {
      let best
      for (const offset of [0.25, 0.55, 0.8]) {
        if (cancelClip) break
        const time = (i + offset) * segment
        await seek(source, time)
        const frame = measure(source, previous)
        if (frame.brightness < 24 || frame.sharp < 32 || (previous && frame.change < 2.3)) continue
        // Prefer neighboring viewpoints and choose the sharpest sample in each short interval.
        const score = frame.sharp / (1 + Math.max(frame.change - 28, 0) / 26)
        if (!best || score > best.score) best = { time, score, pixels: frame.pixels }
      }
      if (cancelClip) break
      if (best) {
        while (queue.size >= 10 && !cancelClip) {
          status("Передача кадров на компьютер…")
          await new Promise(resolve => setTimeout(resolve, 300))
        }
        if (cancelClip) break
        await seek(source, best.time)
        const frame = await frameBlob(source, resolution)
        if (frame && await store(frame, scanMode)) {
          selected++
          previous = best.pixels
        }
      } else {
        skipped++
        rejected++
      }
      el("clip-bar").value = (i + 1) / samples
      status(`Выбрано ${selected} кадров из видео · пропущено ${skipped} участков.`)
    }
    const count = selected ? `Выбрано ${selected} кадров из видео.` : "В видео не найдено подходящих кадров."
    if (cancelClip) status(`Выбор остановлен. ${count}`)
    else if (selected < 12) status(`${count} Можно добавить ещё одно видео с плавным движением и хорошим освещением.`)
    else status(`${count} По окончании передачи нажмите «Завершить съёмку».`)
  } catch (error) { status(error.message) }
  finally {
    source.removeAttribute("src")
    source.load()
    source.remove()
    URL.revokeObjectURL(url)
    processingClip = false
    update()
  }
}
async function addFiles(files) {
  for (const file of files) {
    if (file.size > 16 * 1024 * 1024 || !["image/jpeg", "image/png"].includes(file.type)) {
      rejected++
      status("Добавляйте JPEG или PNG размером до 16 МиБ.")
      continue
    }
    await store(file)
  }
  update()
}
const autoAvailable = typeof navigator.mediaDevices?.getUserMedia === "function"
if (!autoAvailable) {
  el("camera-note").textContent = "Запишите один проход вокруг объекта. Страница сама выберет кадры. Живая камера прямо на странице доступна по доверенному HTTPS."
} else {
  el("record").classList.remove("primary")
}
const canvas = document.createElement("canvas")
const gl = canvas.getContext("webgl2")
el("capabilities").textContent = [
  /iPhone|iPad|iPod/.test(navigator.userAgent) ? "iPhone / iPad" : /Android/.test(navigator.userAgent) ? "Android" : navigator.platform,
  autoAvailable ? "Доступна живая камера" : "Выбор кадров из видео",
  gl ? "WebGL 2" : "WebGL 2 недоступен",
  navigator.gpu ? "WebGPU доступен" : "WebGPU недоступен",
  navigator.xr ? "WebXR доступен" : "WebXR недоступен",
  "Реконструкция по фотографиям",
].join(" · ")
for (let i = 0; i < 12; i++) el("angles").append(document.createElement("span"))
el("mode").onchange = () => { refreshGuide(); update() }
el("enable").onclick = camera
el("stop-camera").onclick = stopCamera
el("auto").onclick = () => { auto = !auto; update(); status(auto ? "Медленно двигайтесь вокруг объекта." : "Автосъёмка на паузе.") }
el("shot").onclick = () => shoot(false)
el("cancel-clip").onclick = () => { cancelClip = true }
for (const id of ["record-video", "choose-video"]) {
  el(id).onchange = async event => { await useVideo(event.target.files[0]); event.target.value = "" }
}
for (const id of ["photos", "gallery"]) el(id).onchange = async event => { await addFiles(event.target.files); event.target.value = "" }
el("finish").onclick = async () => {
  try {
    setState(await request("finish", { method: "POST" }))
    stopCamera()
    status("Кадры на компьютере. Можно начать реконструкцию в редакторе.")
  }
  catch (err) { status(err.message) }
}
el("resume").onclick = async () => {
  try { setState(await request("resume", { method: "POST" })); status("Можно снимать дальше.") }
  catch (err) { status(err.message) }
}
window.addEventListener("deviceorientation", orientation)
window.addEventListener("online", connect)
setInterval(() => { if (auto && performance.now() - lastTime > 640) shoot(true) }, 300)
setInterval(connect, 8000)
refreshGuide()
update()
openQueue().then(connect)

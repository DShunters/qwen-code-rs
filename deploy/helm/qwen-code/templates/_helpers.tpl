{{- define "qwen-code.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{- define "qwen-code.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{- define "qwen-code.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{- define "qwen-code.labels" -}}
helm.sh/chart: {{ include "qwen-code.chart" . }}
{{ include "qwen-code.selectorLabels" . }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{- define "qwen-code.selectorLabels" -}}
app.kubernetes.io/name: {{ include "qwen-code.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{- define "qwen-code.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "qwen-code.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{- define "qwen-code.configMapName" -}}
{{- if .Values.config.create }}
{{- printf "%s-settings" (include "qwen-code.fullname" .) }}
{{- else }}
{{- required "config.existingConfigMap is required when config.create is false" .Values.config.existingConfigMap }}
{{- end }}
{{- end }}

{{- define "qwen-code.secretName" -}}
{{- if .Values.secrets.create }}
{{- printf "%s-env" (include "qwen-code.fullname" .) }}
{{- else }}
{{- .Values.secrets.existingSecret }}
{{- end }}
{{- end }}

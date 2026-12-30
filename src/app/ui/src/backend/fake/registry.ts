// 假的操作登记表：从契约示例 docs/03-规范/契约/示例/operation-registry.v1.1.json（内核 listOperations 的导出）
// 原样摘出十一种操作，只改了 implemented：示例里全是 false（有没有算法由内核在运行时报告），假数据层假装
// 内核做了的九种都有算法，留下"细节"和"修复画笔"两种没有的，用来验证"内核没实现的不出现"。
// 和示例不一致时 tests/fake-backend.test.mjs 会失败；示例更新后重新摘一次。
import type { RegistryExport } from '../../contract/shimmer-contract.ts'

export const FAKE_IMPLEMENTED = ["adjust.whiteBalance","adjust.calibration","adjust.tone","adjust.curve","adjust.color","adjust.hsl","adjust.blackWhite","adjust.colorGrading","adjust.grain"] as const

export const FAKE_REGISTRY: RegistryExport = {
  "format": "shimmer.registry",
  "formatVersion": "1.1",
  "operations": [
    {
      "type": "adjust.whiteBalance",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 10,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "白平衡",
        "en": "White balance"
      },
      "description": {
        "zh": "相对于当前颜色调冷暖和绿品，0 不变。RAW 的绝对色温在冲洗设置里",
        "en": "Warms/cools and shifts green-magenta relative to the current colours; 0 leaves them unchanged. RAW absolute temperature lives in the develop settings"
      },
      "params": [
        {
          "name": "temperature",
          "label": {
            "zh": "色温",
            "en": "Temperature"
          },
          "description": {
            "zh": "负值偏冷（蓝），正值偏暖（黄）",
            "en": "Negative is cooler (blue), positive warmer (yellow)"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "tint",
          "label": {
            "zh": "色调",
            "en": "Tint"
          },
          "description": {
            "zh": "负值偏绿，正值偏品红",
            "en": "Negative is greener, positive more magenta"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -150,
            "max": 150,
            "softMin": -150,
            "softMax": 150,
            "default": 0,
            "step": 1
          }
        }
      ],
      "implemented": true
    },
    {
      "type": "adjust.calibration",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 15,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "原色校准",
        "en": "Calibration"
      },
      "description": {
        "zh": "调整红、绿、蓝三原色的位置，修正相机的整体偏色或做整体风格；灰色不变",
        "en": "Shifts the red, green and blue primaries to correct a camera's colour or set an overall look; greys stay neutral"
      },
      "params": [
        {
          "name": "shadowTint",
          "label": {
            "zh": "阴影色调",
            "en": "Shadow tint"
          },
          "description": {
            "zh": "只调最暗处的偏色，负值偏绿，正值偏品红",
            "en": "Tints the darkest areas only; negative is greener, positive more magenta"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "redHue",
          "label": {
            "zh": "红原色色相",
            "en": "Red hue"
          },
          "description": {
            "zh": "整张图里红色成分的色相，负值偏洋红，正值偏黄；灰色不变",
            "en": "Hue of the red component everywhere; negative towards magenta, positive towards yellow; greys stay neutral"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "redSaturation",
          "label": {
            "zh": "红原色饱和度",
            "en": "Red saturation"
          },
          "description": {
            "zh": "整张图里红色成分的浓淡；灰色不变",
            "en": "Strength of the red component everywhere; greys stay neutral"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "greenHue",
          "label": {
            "zh": "绿原色色相",
            "en": "Green hue"
          },
          "description": {
            "zh": "整张图里绿色成分的色相，负值偏黄，正值偏青；灰色不变",
            "en": "Hue of the green component everywhere; negative towards yellow, positive towards cyan; greys stay neutral"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "greenSaturation",
          "label": {
            "zh": "绿原色饱和度",
            "en": "Green saturation"
          },
          "description": {
            "zh": "整张图里绿色成分的浓淡；灰色不变",
            "en": "Strength of the green component everywhere; greys stay neutral"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "blueHue",
          "label": {
            "zh": "蓝原色色相",
            "en": "Blue hue"
          },
          "description": {
            "zh": "整张图里蓝色成分的色相，负值偏青，正值偏洋红；灰色不变",
            "en": "Hue of the blue component everywhere; negative towards cyan, positive towards magenta; greys stay neutral"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "blueSaturation",
          "label": {
            "zh": "蓝原色饱和度",
            "en": "Blue saturation"
          },
          "description": {
            "zh": "整张图里蓝色成分的浓淡；灰色不变",
            "en": "Strength of the blue component everywhere; greys stay neutral"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        }
      ],
      "implemented": true
    },
    {
      "type": "adjust.tone",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 20,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "影调",
        "en": "Tone"
      },
      "description": {
        "zh": "整体亮度和明暗分布",
        "en": "Overall brightness and tonal distribution"
      },
      "params": [
        {
          "name": "exposure",
          "label": {
            "zh": "曝光",
            "en": "Exposure"
          },
          "description": {
            "zh": "整体变亮或变暗，单位为档，+1 档亮一倍",
            "en": "Brightens or darkens the whole image in stops; +1 doubles the light"
          },
          "value": {
            "type": "number",
            "unit": "ev",
            "min": -10,
            "max": 10,
            "softMin": -5,
            "softMax": 5,
            "default": 0,
            "step": 0.01
          }
        },
        {
          "name": "contrast",
          "label": {
            "zh": "对比度",
            "en": "Contrast"
          },
          "description": {
            "zh": "拉开或压缩明暗差别",
            "en": "Increases or reduces the difference between light and dark"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "highlights",
          "label": {
            "zh": "高光",
            "en": "Highlights"
          },
          "description": {
            "zh": "只调亮部，负值找回过亮的细节",
            "en": "Adjusts bright areas only; negative recovers blown detail"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "shadows",
          "label": {
            "zh": "阴影",
            "en": "Shadows"
          },
          "description": {
            "zh": "只调暗部，正值提亮暗处细节",
            "en": "Adjusts dark areas only; positive opens up shadow detail"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "whites",
          "label": {
            "zh": "白色色阶",
            "en": "Whites"
          },
          "description": {
            "zh": "调整最亮处的位置",
            "en": "Sets the brightest point"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "blacks",
          "label": {
            "zh": "黑色色阶",
            "en": "Blacks"
          },
          "description": {
            "zh": "调整最暗处的位置",
            "en": "Sets the darkest point"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        }
      ],
      "implemented": true
    },
    {
      "type": "adjust.curve",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 30,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "曲线",
        "en": "Curves"
      },
      "description": {
        "zh": "用控制点精细调整明暗和各通道，直线不变",
        "en": "Fine tonal and per-channel control with points; a straight line leaves the image unchanged"
      },
      "params": [
        {
          "name": "rgb",
          "label": {
            "zh": "RGB 曲线",
            "en": "RGB curve"
          },
          "description": {
            "zh": "同时作用于三个通道",
            "en": "Applies to all three channels"
          },
          "value": {
            "type": "curve",
            "default": [
              [
                0,
                0
              ],
              [
                1,
                1
              ]
            ],
            "maxPoints": 16
          }
        },
        {
          "name": "red",
          "label": {
            "zh": "红色通道",
            "en": "Red channel"
          },
          "description": {
            "zh": "只作用于红色通道",
            "en": "Applies to the red channel only"
          },
          "value": {
            "type": "curve",
            "default": [
              [
                0,
                0
              ],
              [
                1,
                1
              ]
            ],
            "maxPoints": 16
          }
        },
        {
          "name": "green",
          "label": {
            "zh": "绿色通道",
            "en": "Green channel"
          },
          "description": {
            "zh": "只作用于绿色通道",
            "en": "Applies to the green channel only"
          },
          "value": {
            "type": "curve",
            "default": [
              [
                0,
                0
              ],
              [
                1,
                1
              ]
            ],
            "maxPoints": 16
          }
        },
        {
          "name": "blue",
          "label": {
            "zh": "蓝色通道",
            "en": "Blue channel"
          },
          "description": {
            "zh": "只作用于蓝色通道",
            "en": "Applies to the blue channel only"
          },
          "value": {
            "type": "curve",
            "default": [
              [
                0,
                0
              ],
              [
                1,
                1
              ]
            ],
            "maxPoints": 16
          }
        }
      ],
      "implemented": true
    },
    {
      "type": "adjust.color",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 40,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "色彩",
        "en": "Color"
      },
      "description": {
        "zh": "整体颜色的浓淡",
        "en": "Overall colour intensity"
      },
      "params": [
        {
          "name": "vibrance",
          "label": {
            "zh": "自然饱和度",
            "en": "Vibrance"
          },
          "description": {
            "zh": "主要加强不鲜艳的颜色，对已经鲜艳的颜色和肤色影响小",
            "en": "Boosts muted colours most, leaving saturated colours and skin tones largely alone"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "saturation",
          "label": {
            "zh": "饱和度",
            "en": "Saturation"
          },
          "description": {
            "zh": "所有颜色一起变浓或变淡，−100 为黑白",
            "en": "Makes all colours stronger or weaker; −100 is black and white"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        }
      ],
      "implemented": true
    },
    {
      "type": "adjust.hsl",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 50,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "HSL 颜色",
        "en": "HSL color"
      },
      "description": {
        "zh": "按颜色分别调整色相、饱和度和明亮度",
        "en": "Adjusts hue, saturation and luminance per colour range"
      },
      "params": [
        {
          "name": "hueRed",
          "label": {
            "zh": "红色色相",
            "en": "Red hue"
          },
          "description": {
            "zh": "只改变画面中红色一带颜色的色相，0 不变",
            "en": "Shifts the hue of red tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "hueOrange",
          "label": {
            "zh": "橙色色相",
            "en": "Orange hue"
          },
          "description": {
            "zh": "只改变画面中橙色一带颜色的色相，0 不变",
            "en": "Shifts the hue of orange tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "hueYellow",
          "label": {
            "zh": "黄色色相",
            "en": "Yellow hue"
          },
          "description": {
            "zh": "只改变画面中黄色一带颜色的色相，0 不变",
            "en": "Shifts the hue of yellow tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "hueGreen",
          "label": {
            "zh": "绿色色相",
            "en": "Green hue"
          },
          "description": {
            "zh": "只改变画面中绿色一带颜色的色相，0 不变",
            "en": "Shifts the hue of green tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "hueAqua",
          "label": {
            "zh": "浅绿色色相",
            "en": "Aqua hue"
          },
          "description": {
            "zh": "只改变画面中浅绿色一带颜色的色相，0 不变",
            "en": "Shifts the hue of aqua tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "hueBlue",
          "label": {
            "zh": "蓝色色相",
            "en": "Blue hue"
          },
          "description": {
            "zh": "只改变画面中蓝色一带颜色的色相，0 不变",
            "en": "Shifts the hue of blue tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "huePurple",
          "label": {
            "zh": "紫色色相",
            "en": "Purple hue"
          },
          "description": {
            "zh": "只改变画面中紫色一带颜色的色相，0 不变",
            "en": "Shifts the hue of purple tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "hueMagenta",
          "label": {
            "zh": "洋红色相",
            "en": "Magenta hue"
          },
          "description": {
            "zh": "只改变画面中洋红一带颜色的色相，0 不变",
            "en": "Shifts the hue of magenta tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "saturationRed",
          "label": {
            "zh": "红色饱和度",
            "en": "Red saturation"
          },
          "description": {
            "zh": "只改变画面中红色一带颜色的饱和度，0 不变",
            "en": "Shifts the saturation of red tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "saturationOrange",
          "label": {
            "zh": "橙色饱和度",
            "en": "Orange saturation"
          },
          "description": {
            "zh": "只改变画面中橙色一带颜色的饱和度，0 不变",
            "en": "Shifts the saturation of orange tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "saturationYellow",
          "label": {
            "zh": "黄色饱和度",
            "en": "Yellow saturation"
          },
          "description": {
            "zh": "只改变画面中黄色一带颜色的饱和度，0 不变",
            "en": "Shifts the saturation of yellow tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "saturationGreen",
          "label": {
            "zh": "绿色饱和度",
            "en": "Green saturation"
          },
          "description": {
            "zh": "只改变画面中绿色一带颜色的饱和度，0 不变",
            "en": "Shifts the saturation of green tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "saturationAqua",
          "label": {
            "zh": "浅绿色饱和度",
            "en": "Aqua saturation"
          },
          "description": {
            "zh": "只改变画面中浅绿色一带颜色的饱和度，0 不变",
            "en": "Shifts the saturation of aqua tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "saturationBlue",
          "label": {
            "zh": "蓝色饱和度",
            "en": "Blue saturation"
          },
          "description": {
            "zh": "只改变画面中蓝色一带颜色的饱和度，0 不变",
            "en": "Shifts the saturation of blue tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "saturationPurple",
          "label": {
            "zh": "紫色饱和度",
            "en": "Purple saturation"
          },
          "description": {
            "zh": "只改变画面中紫色一带颜色的饱和度，0 不变",
            "en": "Shifts the saturation of purple tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "saturationMagenta",
          "label": {
            "zh": "洋红饱和度",
            "en": "Magenta saturation"
          },
          "description": {
            "zh": "只改变画面中洋红一带颜色的饱和度，0 不变",
            "en": "Shifts the saturation of magenta tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "luminanceRed",
          "label": {
            "zh": "红色明亮度",
            "en": "Red luminance"
          },
          "description": {
            "zh": "只改变画面中红色一带颜色的明亮度，0 不变",
            "en": "Shifts the luminance of red tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "luminanceOrange",
          "label": {
            "zh": "橙色明亮度",
            "en": "Orange luminance"
          },
          "description": {
            "zh": "只改变画面中橙色一带颜色的明亮度，0 不变",
            "en": "Shifts the luminance of orange tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "luminanceYellow",
          "label": {
            "zh": "黄色明亮度",
            "en": "Yellow luminance"
          },
          "description": {
            "zh": "只改变画面中黄色一带颜色的明亮度，0 不变",
            "en": "Shifts the luminance of yellow tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "luminanceGreen",
          "label": {
            "zh": "绿色明亮度",
            "en": "Green luminance"
          },
          "description": {
            "zh": "只改变画面中绿色一带颜色的明亮度，0 不变",
            "en": "Shifts the luminance of green tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "luminanceAqua",
          "label": {
            "zh": "浅绿色明亮度",
            "en": "Aqua luminance"
          },
          "description": {
            "zh": "只改变画面中浅绿色一带颜色的明亮度，0 不变",
            "en": "Shifts the luminance of aqua tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "luminanceBlue",
          "label": {
            "zh": "蓝色明亮度",
            "en": "Blue luminance"
          },
          "description": {
            "zh": "只改变画面中蓝色一带颜色的明亮度，0 不变",
            "en": "Shifts the luminance of blue tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "luminancePurple",
          "label": {
            "zh": "紫色明亮度",
            "en": "Purple luminance"
          },
          "description": {
            "zh": "只改变画面中紫色一带颜色的明亮度，0 不变",
            "en": "Shifts the luminance of purple tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "luminanceMagenta",
          "label": {
            "zh": "洋红明亮度",
            "en": "Magenta luminance"
          },
          "description": {
            "zh": "只改变画面中洋红一带颜色的明亮度，0 不变",
            "en": "Shifts the luminance of magenta tones only; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        }
      ],
      "implemented": true
    },
    {
      "type": "adjust.blackWhite",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 55,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "黑白",
        "en": "Black & white"
      },
      "description": {
        "zh": "转成黑白，并按原来的颜色分别调明暗；之后的颜色分级仍可以给黑白照片染色",
        "en": "Converts to black and white with per-colour brightness; color grading afterwards can still tone the result"
      },
      "params": [
        {
          "name": "amount",
          "label": {
            "zh": "强度",
            "en": "Amount"
          },
          "description": {
            "zh": "0 是原来的彩色，100 是完全黑白，中间是半彩色",
            "en": "0 keeps the original colours, 100 is fully black and white"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "red",
          "label": {
            "zh": "红色",
            "en": "Red"
          },
          "description": {
            "zh": "转成黑白时红色一带的明暗，负值变暗，正值变亮；强度为 0 时不起作用",
            "en": "How bright red tones become in black and white; has no effect while the amount is 0"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "orange",
          "label": {
            "zh": "橙色",
            "en": "Orange"
          },
          "description": {
            "zh": "转成黑白时橙色一带的明暗，负值变暗，正值变亮；强度为 0 时不起作用",
            "en": "How bright orange tones become in black and white; has no effect while the amount is 0"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "yellow",
          "label": {
            "zh": "黄色",
            "en": "Yellow"
          },
          "description": {
            "zh": "转成黑白时黄色一带的明暗，负值变暗，正值变亮；强度为 0 时不起作用",
            "en": "How bright yellow tones become in black and white; has no effect while the amount is 0"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "green",
          "label": {
            "zh": "绿色",
            "en": "Green"
          },
          "description": {
            "zh": "转成黑白时绿色一带的明暗，负值变暗，正值变亮；强度为 0 时不起作用",
            "en": "How bright green tones become in black and white; has no effect while the amount is 0"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "aqua",
          "label": {
            "zh": "浅绿色",
            "en": "Aqua"
          },
          "description": {
            "zh": "转成黑白时浅绿色一带的明暗，负值变暗，正值变亮；强度为 0 时不起作用",
            "en": "How bright aqua tones become in black and white; has no effect while the amount is 0"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "blue",
          "label": {
            "zh": "蓝色",
            "en": "Blue"
          },
          "description": {
            "zh": "转成黑白时蓝色一带的明暗，负值变暗，正值变亮；强度为 0 时不起作用",
            "en": "How bright blue tones become in black and white; has no effect while the amount is 0"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "purple",
          "label": {
            "zh": "紫色",
            "en": "Purple"
          },
          "description": {
            "zh": "转成黑白时紫色一带的明暗，负值变暗，正值变亮；强度为 0 时不起作用",
            "en": "How bright purple tones become in black and white; has no effect while the amount is 0"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "magenta",
          "label": {
            "zh": "洋红",
            "en": "Magenta"
          },
          "description": {
            "zh": "转成黑白时洋红一带的明暗，负值变暗，正值变亮；强度为 0 时不起作用",
            "en": "How bright magenta tones become in black and white; has no effect while the amount is 0"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        }
      ],
      "implemented": true
    },
    {
      "type": "adjust.colorGrading",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 60,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "颜色分级",
        "en": "Color grading"
      },
      "description": {
        "zh": "给阴影、中间调、高光分别染色",
        "en": "Tints shadows, midtones and highlights separately"
      },
      "params": [
        {
          "name": "shadowsHue",
          "label": {
            "zh": "阴影色相",
            "en": "Shadows hue"
          },
          "description": {
            "zh": "给阴影染上的颜色（色相角）",
            "en": "Hue of the tint applied to the shadows"
          },
          "value": {
            "type": "number",
            "unit": "degrees",
            "min": 0,
            "max": 360,
            "softMin": 0,
            "softMax": 360,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "shadowsSaturation",
          "label": {
            "zh": "阴影饱和度",
            "en": "Shadows saturation"
          },
          "description": {
            "zh": "给阴影染色的浓度，0 不染色",
            "en": "Strength of the shadows tint; 0 applies none"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "shadowsLuminance",
          "label": {
            "zh": "阴影明亮度",
            "en": "Shadows luminance"
          },
          "description": {
            "zh": "调亮或调暗阴影，0 不变",
            "en": "Brightens or darkens the shadows; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "midtonesHue",
          "label": {
            "zh": "中间调色相",
            "en": "Midtones hue"
          },
          "description": {
            "zh": "给中间调染上的颜色（色相角）",
            "en": "Hue of the tint applied to the midtones"
          },
          "value": {
            "type": "number",
            "unit": "degrees",
            "min": 0,
            "max": 360,
            "softMin": 0,
            "softMax": 360,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "midtonesSaturation",
          "label": {
            "zh": "中间调饱和度",
            "en": "Midtones saturation"
          },
          "description": {
            "zh": "给中间调染色的浓度，0 不染色",
            "en": "Strength of the midtones tint; 0 applies none"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "midtonesLuminance",
          "label": {
            "zh": "中间调明亮度",
            "en": "Midtones luminance"
          },
          "description": {
            "zh": "调亮或调暗中间调，0 不变",
            "en": "Brightens or darkens the midtones; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "highlightsHue",
          "label": {
            "zh": "高光色相",
            "en": "Highlights hue"
          },
          "description": {
            "zh": "给高光染上的颜色（色相角）",
            "en": "Hue of the tint applied to the highlights"
          },
          "value": {
            "type": "number",
            "unit": "degrees",
            "min": 0,
            "max": 360,
            "softMin": 0,
            "softMax": 360,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "highlightsSaturation",
          "label": {
            "zh": "高光饱和度",
            "en": "Highlights saturation"
          },
          "description": {
            "zh": "给高光染色的浓度，0 不染色",
            "en": "Strength of the highlights tint; 0 applies none"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "highlightsLuminance",
          "label": {
            "zh": "高光明亮度",
            "en": "Highlights luminance"
          },
          "description": {
            "zh": "调亮或调暗高光，0 不变",
            "en": "Brightens or darkens the highlights; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "globalHue",
          "label": {
            "zh": "全局色相",
            "en": "Global hue"
          },
          "description": {
            "zh": "给全局染上的颜色（色相角）",
            "en": "Hue of the tint applied to the global"
          },
          "value": {
            "type": "number",
            "unit": "degrees",
            "min": 0,
            "max": 360,
            "softMin": 0,
            "softMax": 360,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "globalSaturation",
          "label": {
            "zh": "全局饱和度",
            "en": "Global saturation"
          },
          "description": {
            "zh": "给全局染色的浓度，0 不染色",
            "en": "Strength of the global tint; 0 applies none"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "globalLuminance",
          "label": {
            "zh": "全局明亮度",
            "en": "Global luminance"
          },
          "description": {
            "zh": "调亮或调暗全局，0 不变",
            "en": "Brightens or darkens the global; 0 leaves them unchanged"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "blending",
          "label": {
            "zh": "混合",
            "en": "Blending"
          },
          "description": {
            "zh": "阴影、中间调、高光三段颜色之间的过渡宽度",
            "en": "How much the shadow, midtone and highlight tints overlap"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 50,
            "step": 1
          }
        },
        {
          "name": "balance",
          "label": {
            "zh": "平衡",
            "en": "Balance"
          },
          "description": {
            "zh": "把阴影和高光的分界往暗或往亮移",
            "en": "Moves the split between shadow and highlight tints"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": -100,
            "max": 100,
            "softMin": -100,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        }
      ],
      "implemented": true
    },
    {
      "type": "adjust.detail",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 70,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "细节",
        "en": "Detail"
      },
      "description": {
        "zh": "锐化和降噪",
        "en": "Sharpening and noise reduction"
      },
      "params": [
        {
          "name": "sharpenAmount",
          "label": {
            "zh": "锐化数量",
            "en": "Sharpening amount"
          },
          "description": {
            "zh": "锐化的强度，0 不锐化",
            "en": "Strength of sharpening; 0 applies none"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 150,
            "softMin": 0,
            "softMax": 150,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "sharpenRadius",
          "label": {
            "zh": "锐化半径",
            "en": "Sharpening radius"
          },
          "description": {
            "zh": "锐化作用的细节大小（原图像素）",
            "en": "Size of the details being sharpened, in source pixels"
          },
          "value": {
            "type": "number",
            "unit": "pixels",
            "min": 0.5,
            "max": 3,
            "softMin": 0.5,
            "softMax": 3,
            "default": 1,
            "step": 0.1
          }
        },
        {
          "name": "sharpenDetail",
          "label": {
            "zh": "锐化细节",
            "en": "Sharpening detail"
          },
          "description": {
            "zh": "越高越强调细小纹理",
            "en": "Higher values emphasise finer texture"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 25,
            "step": 1
          }
        },
        {
          "name": "sharpenMasking",
          "label": {
            "zh": "锐化蒙版",
            "en": "Sharpening masking"
          },
          "description": {
            "zh": "越高越只锐化边缘、不锐化平坦区域",
            "en": "Higher values restrict sharpening to edges"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "noiseReduction",
          "label": {
            "zh": "明亮度降噪",
            "en": "Luminance noise reduction"
          },
          "description": {
            "zh": "去掉明暗颗粒，0 不降噪",
            "en": "Removes luminance grain; 0 applies none"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "colorNoiseReduction",
          "label": {
            "zh": "颜色降噪",
            "en": "Color noise reduction"
          },
          "description": {
            "zh": "去掉彩色斑点，0 不降噪",
            "en": "Removes colour speckles; 0 applies none"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        }
      ],
      "implemented": false
    },
    {
      "type": "adjust.grain",
      "opVersion": 1,
      "layerKinds": [
        "adjustment"
      ],
      "order": 90,
      "localizable": true,
      "target": "none",
      "name": {
        "zh": "颗粒",
        "en": "Grain"
      },
      "description": {
        "zh": "加胶片一样的颗粒。同一张照片、同样的参数，每次出来的颗粒都一样",
        "en": "Adds film-like grain; the same photo and settings always give the same grain"
      },
      "params": [
        {
          "name": "amount",
          "label": {
            "zh": "数量",
            "en": "Amount"
          },
          "description": {
            "zh": "颗粒的明显程度，0 没有颗粒",
            "en": "How visible the grain is; 0 adds none"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 0,
            "step": 1
          }
        },
        {
          "name": "size",
          "label": {
            "zh": "大小",
            "en": "Size"
          },
          "description": {
            "zh": "颗粒的粗细，按原图像素计",
            "en": "Size of the grain, measured in source pixels"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 25,
            "step": 1
          }
        },
        {
          "name": "roughness",
          "label": {
            "zh": "粗糙度",
            "en": "Roughness"
          },
          "description": {
            "zh": "越高颗粒越不均匀",
            "en": "Higher values make the grain more irregular"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0,
            "max": 100,
            "softMin": 0,
            "softMax": 100,
            "default": 50,
            "step": 1
          }
        }
      ],
      "implemented": true
    },
    {
      "type": "retouch.heal",
      "opVersion": 1,
      "layerKinds": [
        "retouch"
      ],
      "order": 10,
      "localizable": false,
      "target": "required",
      "name": {
        "zh": "修复画笔",
        "en": "Healing brush"
      },
      "description": {
        "zh": "去掉斑点、杂点：目标里的每个点各修一处，点可以单独开关。没有点时不改变画面",
        "en": "Removes blemishes and specks: each point in the target is healed; points can be toggled individually. No points means no change"
      },
      "params": [
        {
          "name": "mode",
          "label": {
            "zh": "方式",
            "en": "Mode"
          },
          "description": {
            "zh": "heal 修复（融合周围的颜色），clone 仿制（照搬取样处）",
            "en": "heal blends with the surroundings; clone copies the sampled area"
          },
          "value": {
            "type": "choice",
            "options": [
              {
                "value": "heal",
                "label": {
                  "zh": "修复",
                  "en": "Heal"
                }
              },
              {
                "value": "clone",
                "label": {
                  "zh": "仿制",
                  "en": "Clone"
                }
              }
            ],
            "default": "heal"
          }
        }
      ],
      "implemented": false
    }
  ],
  "layerKinds": [
    {
      "kind": "adjustment",
      "name": {
        "zh": "调整图层",
        "en": "Adjustment layer"
      },
      "description": {
        "zh": "一组调整，可加蒙版只作用于局部。最底下的基础调整图层不能删除和移动",
        "en": "A set of adjustments, optionally masked to a local area. The bottom base adjustment layer cannot be removed or moved"
      },
      "properties": []
    },
    {
      "kind": "retouch",
      "name": {
        "zh": "修复图层",
        "en": "Retouch layer"
      },
      "description": {
        "zh": "修复画笔和液化",
        "en": "Healing and liquify"
      },
      "properties": []
    },
    {
      "kind": "pixel",
      "name": {
        "zh": "像素图层",
        "en": "Pixel layer"
      },
      "description": {
        "zh": "引用一份图像资产（生成的内容或导入的图片），带位置、缩放、旋转",
        "en": "References an image asset (generated content or an imported picture) with position, scale and rotation"
      },
      "properties": [
        {
          "name": "center",
          "label": {
            "zh": "位置",
            "en": "Position"
          },
          "description": {
            "zh": "图像中心在原图坐标里的位置",
            "en": "Centre of the image in source coordinates"
          },
          "value": {
            "type": "point",
            "default": [
              0.5,
              0.5
            ]
          }
        },
        {
          "name": "scale",
          "label": {
            "zh": "缩放",
            "en": "Scale"
          },
          "description": {
            "zh": "1 表示图像的长边等于原图的长边",
            "en": "1 means the image's long edge equals the source's long edge"
          },
          "value": {
            "type": "number",
            "unit": "none",
            "min": 0.01,
            "max": 100,
            "softMin": 0.01,
            "softMax": 100,
            "default": 1,
            "step": 0.01
          }
        },
        {
          "name": "rotation",
          "label": {
            "zh": "旋转",
            "en": "Rotation"
          },
          "description": {
            "zh": "顺时针为正",
            "en": "Clockwise is positive"
          },
          "value": {
            "type": "number",
            "unit": "degrees",
            "min": -180,
            "max": 180,
            "softMin": -180,
            "softMax": 180,
            "default": 0,
            "step": 0.1
          }
        }
      ]
    }
  ],
  "layerProperties": [
    {
      "name": "opacity",
      "label": {
        "zh": "不透明度",
        "en": "Opacity"
      },
      "description": {
        "zh": "图层效果的强度，0 等于没有这一层",
        "en": "Strength of the layer; 0 is the same as no layer"
      },
      "value": {
        "type": "number",
        "unit": "none",
        "min": 0,
        "max": 1,
        "softMin": 0,
        "softMax": 1,
        "default": 1,
        "step": 0.01
      }
    },
    {
      "name": "blendMode",
      "label": {
        "zh": "混合模式",
        "en": "Blend mode"
      },
      "description": {
        "zh": "图层结果与下方结果的合成方式",
        "en": "How the layer's result combines with the result below it"
      },
      "value": {
        "type": "choice",
        "options": [
          {
            "value": "normal",
            "label": {
              "zh": "正常",
              "en": "Normal"
            }
          },
          {
            "value": "multiply",
            "label": {
              "zh": "正片叠底",
              "en": "Multiply"
            }
          },
          {
            "value": "screen",
            "label": {
              "zh": "滤色",
              "en": "Screen"
            }
          },
          {
            "value": "overlay",
            "label": {
              "zh": "叠加",
              "en": "Overlay"
            }
          },
          {
            "value": "softLight",
            "label": {
              "zh": "柔光",
              "en": "Soft light"
            }
          },
          {
            "value": "darken",
            "label": {
              "zh": "变暗",
              "en": "Darken"
            }
          },
          {
            "value": "lighten",
            "label": {
              "zh": "变亮",
              "en": "Lighten"
            }
          },
          {
            "value": "color",
            "label": {
              "zh": "颜色",
              "en": "Color"
            }
          },
          {
            "value": "luminosity",
            "label": {
              "zh": "明度",
              "en": "Luminosity"
            }
          }
        ],
        "default": "normal"
      }
    }
  ],
  "maskShapes": [
    {
      "value": "brush",
      "label": {
        "zh": "画笔",
        "en": "Brush"
      }
    },
    {
      "value": "linearGradient",
      "label": {
        "zh": "线性渐变",
        "en": "Linear gradient"
      }
    },
    {
      "value": "radialGradient",
      "label": {
        "zh": "径向渐变",
        "en": "Radial gradient"
      }
    },
    {
      "value": "luminanceRange",
      "label": {
        "zh": "亮度范围",
        "en": "Luminance range"
      }
    },
    {
      "value": "colorRange",
      "label": {
        "zh": "颜色范围",
        "en": "Color range"
      }
    },
    {
      "value": "bitmap",
      "label": {
        "zh": "位图",
        "en": "Bitmap"
      }
    }
  ]
}
